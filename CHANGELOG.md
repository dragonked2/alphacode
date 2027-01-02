# Changelog

All notable changes to Alphacode are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.1.54]

### Fixed

- Stopped provider-deferral and local-deferral turns from showing cooldown/limitation messaging or blocking continuation; preserved tasks stay available for normal retry/fallback flow.
- Clarified hunt/runtime guidance to avoid identical retry loops: timeout and scope-block messages now direct the agent to record the blocker and continue with in-scope or alternative approaches.
- Clarified hunt-mode held-command guidance so missions that explicitly authorize evidence preservation pass a substantive justification on the first attempt.
- Added hunt closure discipline: repeated identical failures are capped and recorded as blockers, and missions with named deliverables must verify the artifact exists before ending.
- Fixed Termux (Android arm64) source builds by making `arboard` non-Android-only and adding a Termux clipboard backend (`termux-clipboard-get/set`, with OSC 52 copy fallback).
- Preserved tool-call thought signatures in interactive conversation history so providers can reuse them on follow-up requests.
- Kept Gemini API thought signatures with their original tool calls when streaming and sending follow-up requests through Google's OpenAI-compatible endpoint.
- Fixed Groq login validation returning HTTP 404 by replacing the retired `llama-3.1-8b-instant` default with `openai/gpt-oss-20b`.
- Filtered Groq speech, transcription, and safety models from `/model` and blocked selecting them for chat.

### Added

- Added Anubis Router (`anubisrouter`) as an OpenAI-compatible API-key provider (`ANUBIS_ROUTER_API_KEY`, `https://api.anubisrouter.com/v1`), defaulting to `deepseek/deepseek-v4.1-flash`.
- Added AI API (`aiapi-network`) as an OpenAI-compatible API-key provider (`AIAPI_NETWORK_API_KEY`, `https://api.aiapi.network/v1`), with live text-model discovery and default `deepseek-v4.1-flash`.

## [1.1.53]



### Added

- Added TrustedRouter (`trustedrouter`) as an OpenAI-compatible API-key provider (`TRUSTEDROUTER_API_KEY`, `https://api.trustedrouter.com/v1`), defaulting to `deepseek/deepseek-v4-flash`. Requests to it carry `X-Title: Alphacode`.

### Fixed

- Retried Gemini `generateContent` requests that fail with a missing `thought_signature` error.
- Hardened Windows CI/test reliability: repaired `deny.toml` UTF-8 encoding, removed a duplicate command-risk wrapper table declaration, and made checkpoint/program-queue persistence retry transient filesystem errors.

## [1.1.52]

### Fixed

- Removed the session token/time budget guard that could halt long-running sessions with a partial-budget message.
- Sanitized NUL (U+0000) characters from OpenAI-compatible prompt payloads to prevent invalid-request 400 errors.
- Cleaned up the desktop GUI composer model picker and reasoning-effort controls for a clearer, more consistent layout.

## [1.1.51]

### Added

- Added MartLLM (`martllm`) as an OpenAI-compatible API-key provider (`MARTLLM_API_KEY`, `https://api.martllm.com/v1`), defaulting to `deepseek/deepseek-v4.1-flash`.
- Added durable session stall safeguards with cumulative token/time budgets, repeated-failure blocking, checkpoint pins, command progress heartbeats, and stall reports.
- Added a session-isolated out-of-band callback listener and operator handoff for scope requests and finding decisions, plus coverage planning, reassessment queues, and ledger-based submission reports.
- Added hunt workflow recovery for blocked leads, investigation evidence, browser fetch, and swarm/todo operations.
- Added the native `probe` tool: bounded, non-destructive typed probes (decoy scan, CORS, cookie flags, host header, security headers, GraphQL introspection, takeover fingerprint, storage listing) wired through the registry, disclosure tiers, capability manifest, scope gate, evidence recording, and hunt strategy; a probe hit is a candidate for `classify_control`, never a finding.
- Added hunt-mode hardening policy H1â€“H6 in the command-risk gate: pipe-to-shell denied outright; third-party download-to-file, clone, package install, key access, and target-supplied artifact execution held for substantive justification, with rule ids in the reason.
- Added an adaptive strategy engine: the coverage matrix grows to 127 classes from 103 (host header, webhook forgery, refresh-token abuse, LLM prompt-injection and output-handling, MCP tool poisoning, cloud IAM/Kubernetes/container exposure, mobile exported components, and more), with gap-seeded leads, depth/rotate directives, and strategy directives carried in investigation responses.
- Added bundled surface references for AI/chat, cloud/container, CMS, webhook, decoy-defense, CVE/EOL, engagement-contract, internal-AD, mobile, patch-diff, and reverse-engineering surfaces.
- Added Scrokroad as an OpenAI-compatible provider (`alphacode login`, `SCROKROAD_API_KEY`).
- Added the `X-Pplx-Integration: alphacode` header to Perplexity requests. (Contributed by @qirh in #210.)

### Improved

- Improved engagement scope containment and grant protection, network exchange accounting, duplicate mutation visibility, and hunt coverage reporting.
- Improved panic recovery and crash diagnostics, session schema compatibility, background worker resilience, secret redaction, and compaction state preservation.
- Improved browser and web response extraction, HTTP challenge handling, streamed tool output bounds, GUI streaming updates, and swarm task ownership checks.
- Improved provider streaming: compaction trigger ordering, stall budgets, parser flood caps, and tool-call ordering.
- Improved performance: history copy chain, engagement scans, startup, and `/model` and `/sessions` lag.
- Improved automatic compaction: the automatic free route, unknown-context models, and session-history warnings now use a 100k-token working set.
- Improved GUI and TUI work: context-usage wording and limit detection, prompt-size budget bar, generation rate excluding tool time, `Ctrl+Enter` slash routing, workspace switching state, command history bounds, and Windows path handling.
- Improved the desktop GUI composer with an inline model picker and reasoning-effort controls above the input, keyboard-accessible model search, and a Stop button that reports its stopping state.

### Fixed

- Fixed multiple hunt runtime dead ends, scope self-authorization paths, incomplete operator decision states, and missing evidence/reassessment handoffs.
- Fixed readable-content fallbacks that could expose script-heavy HTML, challenge detection on non-HTML content, token accounting for history-only reasoning, and capped streamed error results.
- Fixed `classify_control` candidate â†’ Supported always erroring (illegal transition, error swallowed), which kept depth mode from firing from candidates; added the dedicated `mark_supported` gate and surfaced `supported_marked` in the response.
- Fixed measurement regressions: findings provenance sweep, scope vs. intent handling, and plateau rotation.
- Fixed `provider-doctor --tier catalog|full` refusing keyless local OpenAI-compatible endpoints (LM Studio, Ollama, or a localhost `ALPHACODE_OPENAI_COMPAT_API_BASE`) with "no API key found"; it now probes them without an `Authorization` header and still requires a key for keyed providers. (Contributed by @raullenchai in #209.)
- Fixed remote `/info`, `/context`, `/cache stats`, `/doctor`, `/support`, header, status, and picker displays so internal routing aliases and AlphaCloud pool members present as `AlphaCloud`; `/info` and support diagnostics report the running tagged build version and commit.
- Fixed structured investigation replanning so an active `Investigating` lead keeps its status and reports the actual state, and preserved partial stdout/stderr captured before an input-shell timeout.
- Fixed browser text extraction to honor the raised content ceiling while keeping HTML extraction at its existing limit.
- Fixed Windows TUI mouse capture requesting urxvt (1015) reports that ConPTY cannot decode and that leaked escape text into the composer; SGR (1006) reporting is used and stale 1015 mode is still cleared on entry and exit.
- Fixed MCP stdio subprocesses inheriting provider and application credentials from the parent environment; explicit server `env` entries still apply, and platform, proxy and certificate variables stay inherited.
- Fixed settings mutations rewriting a malformed or unreadable `config.toml` with defaults; `Config::mutate_config` now loads strictly and leaves the damaged file untouched while still creating a missing config.
- Fixed the desktop GUI turn never settling after a reply or Stop: terminal `Done`/`Interrupted` events were swallowed before the owned-chat loop could finish, leaving the Working timer and busy state stuck; cancellation now reports progress immediately.
- Fixed compaction accepting empty or refusal-shaped summaries (including content-filter stop reasons), which could replace original context with a refusal; rejected results no longer advance coverage.
- Removed the unused deduplication module.

### Validation

- Validation results are recorded in the release job summary and GitHub Actions checks for the tagged revision.

## [1.1.50]

### Added

- Added uncensored.com image generation through the provider catalog and the existing image generation tool.
- Added context working-set projection, reuse of duplicate tool results, canonical tool ordering, and compact tool results to reduce repeated prompt and history work.
- Added accessible GUI chat archive and quick-open flows, improved slash-command ranking, and broader keyboard and focus handling.
- Added bug-bounty claim checks and evidence accounting, live findings mirroring, observed-surface skill routing, and new hardware and mobile CTF skills.
- Added read-path, MCP protocol, desktop backend, transcript search, onboarding, model-selection, and responsive session-picker regression coverage.

### Improved

- Reduced core hot-path work in receipt lookup, provider history preparation, skill search, batch progress publication, and engagement state loading. Added bounded request preparation, context budgets, schema caching, provider-message reuse, and finite GUI and HTTP waits.
- Improved agent continuation and termination decisions with shared continuation limits, progress-aware retries, and evidence-backed completion. Investigation prompts now route skills from observed application behavior and preserve live findings and proof provenance.
- Improved browser and HTTP response handling, tool input and output limits, todo progress, compaction, secret redaction, and security proof records.
- Improved GUI workspace and file operations, chat lifecycle and archive state, composer behavior, dialogs, connectors, tool catalog, workflow and recon panels, and attachment handling.
- Improved TUI model browsing and selection, onboarding, session filtering and rendering, composer guidance, transcript search, and responsive layouts.
- Updated resvg to 0.49, tokio-tungstenite to 0.30, similar to 3, windows-sys to 0.61, and the grouped Cargo patch and minor dependencies.

### Fixed

- Fixed repeated processing and unbounded waits in core, GUI, and HTTP paths, and corrected process-presence checks to use process identity.
- Fixed investigation false completion and weak evidence handling; completion now accounts for open leads and untested coverage, and unproven flags are marked as unproven.
- Fixed MCP connection and protocol handling, read tool behavior, desktop backend support, and provider image-generation routing.
- Fixed GUI chat and workspace state recovery, archive and quick-open accessibility, composer interactions, and stale or partial tool and workflow state.
- Fixed TUI model selection, onboarding, session-picker sizing, transcript search, and composer rendering regressions.
- Fixed todo writes that omitted `completion_confidence` on open items; completed items still require an evidence-backed score, with a precise corrective error when it is missing.
- Fixed HTTPFlow `import_cookies` so an empty capture can initialize an actor without triggering a misleading missing-input error; supplied cookie pairs remain validated.
- Fixed prompt-cache byte accounting for OpenAI reasoning and compaction blocks, and reserved space for every hunt reference name in reduced prompt budgets.
- Stabilized queue-pressure and scratch-cleanup regressions across Windows and Unix, and aligned picker and onboarding regressions with the intended hidden-alias and terminal-rendering behavior.
- Preserved all in-flight local GUI, TUI, MCP, dictation, desktop, file-operation, and test changes in this release.
## [1.1.49]

### Added

- AlphaCloud provides a free, no-key default route, with automatic fallback across confirmed free models and support for image-capable routes.
- Desktop control tools inspect and operate supported applications with permission checks, safer action handling, and an MCP desktop interface.
- Dictation is available in the TUI and GUI, with platform speech recognition and configurable command integration.
- The GUI adds an artifact shelf, virtualized tool catalog, tool call cards, workspace file operations, and clearer workflow and recon views.
- Security investigations add adaptive hunt orchestration, tool effect tracking, access bypass mutation families, and exposure analysis.
- Agent capability awareness exposes route and tool constraints to turn planning and execution.
- The source hygiene check detects corrupted UTF-8 text and unsafe HTML sinks in the desktop frontend.

### Improved

- GUI workspace switching, chat resume, file browsing, terminal and diff panes, tool catalog search, and workflow state preserve context and recover more cleanly from partial or failed requests.
- GUI dialogs and panels improve keyboard focus recovery, responsive layout, accessibility, scrolling, and stream-follow behavior.
- TUI session picking, model selection, onboarding, update status, input hints, and error feedback provide clearer state and recovery paths.
- Streaming buffers and incremental Markdown rendering reduce repeated processing while keeping partial output coherent through edits and retries.
- Provider catalogs, reasoning controls, OpenRouter direct routes, free model pool rotation, and route health checks handle route-specific capabilities and failures more consistently. Reasoning defaults to the strongest supported model level and clamps to each route's advertised capabilities.
- AlphaCloud now uses the pinned stable route, while free-route selection rotates around unhealthy or failed identities.
- Background task status, session watchdogs, compaction, memory retrieval, and usage accounting preserve more context and diagnostics through long or interrupted runs. Long context and provider message caching handle larger conversations more carefully.
- Todo plans track completion confidence and history, retain partial plans, and require evidence-backed completion scores.
- Tool argument coercion, schema preflight, shell execution, HTTP flows, browser transfers, and patch handling cover more malformed inputs and failure paths. Recon tools share safer bounded input and output handling.
- Alphagrep improves bounded file traversal, filtering, parallel scanning, and result rendering for large or irregular repositories.

### Fixed

- GUI workspace and session operations keep the selected folder, active chat, and backend aligned when resuming or switching chats.
- Provider retries, stream events, free-route selection, and model catalog refresh recover more reliably after transport and service failures.
- Tool preflight and normalization handle provider-produced strings, aliases, nullable fields, and partial todo plans without losing valid work.
- Background tasks persist failed exit details and clean up failed status writes; session recovery retains useful state after interruptions.
- Desktop actions validate targets and permissions before execution, and tool output handling preserves images and structured results.
- GUI chat and workspace state remain aligned during switches, reloads, and recovery, and upload, transcript, and tool-result handling preserve more content.
- Browser media transfer and streamed tool result handling preserve content across tool and provider boundaries.
- Incremental TUI transcript caches keep prompt anchored images and message boundaries aligned after appends and edits.
- Desktop admission recognizes ordinary app launch requests, and desktop tool schemas fit provider prompt limits while retaining mode and confirmation guidance.
- Browser navigation accepts the empty `about:blank` page, and recon list inputs require existing files before launch.

## [1.1.48]

### Improved

- Investigation plans now carry complete experiment context, expected behavior, controls, and verification guidance into execution.
- Provider setup, authentication, model selection, and account switching work more consistently across the CLI, TUI, and GUI.
- GUI workspace tools, swarm views, telemetry, and conversation controls provide clearer state and more reliable interactions.
- Agent missions, checkpoint recovery, task planning, and swarm coordination preserve context and report progress more reliably.
- Substantial goals receive persisted, stepwise plans that resume against the latest target and verified progress.
- Investigation workflows now return a clear blocked status when operator scope is missing, so agents continue offline without retrying unauthorized actions.
- OpenAI-compatible streams preserve assistant text returned as content-part arrays, including messages that also invoke tools.
- GUI workspace chats resume per folder, remember workspace model choices, and expose clearer retry status and recovery actions.
- Optional Bedrock builds compile cleanly, and streaming retries stop quickly on repeated connection failures while rotating configured keys where available.
- Bug bounty workflows add business logic and encoding mutation coverage, including a bundled WAF encoding bypass skill.

### Fixed

- Release CI now checks the current AlphaCloud provider order and labels, accepts the bounded checkpoint and receipt recovery behavior, and keeps locally configured models out of remote pickers. Curl URL quoting also refuses Windows environment expansion.
- Shell URL handling, patch/edit operations, tool output comparison, and command completion handle additional edge cases safely.
- Provider transports improve cancellation, retry recovery, streaming, and configuration behavior across supported providers.
- Session persistence and protocol event handling retain state more consistently across reconnects and remote updates.
- TUI input, model selection, layout, and rendering cover additional regression cases.

### Improved

- **GUI sidebar displays all workspaces as a collapsible tree with live activity indicators.**
  Workspaces persist their collapsed state through the existing SQLite `collapsed_workspaces` backing store, include a header toggle to collapse or expand all folders and add new folders, provide a per-workspace `+` action to start a chat directly in that folder, and show `working` / `attention` badges on workspace headers even when collapsed.
- **GUI remembers the preferred model per workspace.**
  Switching between projects restores each workspace's most recently selected model (falling back to the last global pick for newly opened folders) while still honoring catalog availability.
- **GUI conversation title resolution and error recovery actions.**
  Extracted pure title-resolution and error-recovery helpers with unit tests. Bare folder names returned transiently by the server are treated as placeholders when a prompt exists; prompt-derived titles skip code fences, attachment markers, and leading Arabic/English filler. Error cards now surface one-click **Compact Context** on context-limit errors, **Open Folder** on workspace errors, and **Switch Model** / **Provider Settings** on failed-send, retry-exhausted, or disabled-feature errors. Inline chat-load errors also support bounded pane-local dismissal.

### Fixed

- Investigation plans use the structured experiment's expected behavior and derive verification steps from its controls and oracle when those top-level fields are omitted. Stale lead IDs now show how to recover the current ID.
- **GUI workspace switching no longer causes split-brain between the selected folder and the active chat.**
  Previously `handleSelectWorkspace` updated only the sidebar, explorer, and terminal while leaving the conversation pane and backend attached to the previous workspace's chat, and `resume_stored_chat` did not return or sync `working_dir` when adopting a parked background chat or loading from disk. The GUI now persists `last_chat_by_workspace` in SQLite (cleaned up when a chat or workspace is removed), restores each workspace's last active chat (or opens a fresh draft bound to that folder when none exist), routes any non-owned saved or parked chat through `resume_chat`, and keeps `active_workspace` synchronized in both directions.
- **Streaming provider retries now fail fast on repeated pre-response connection failures and report live retry status.**
  When an endpoint is unreachable or closes the TLS handshake before returning any HTTP status, the OpenAI-compatible streaming loop previously retried all 30 attempts with exponential backoff up to 180s without emitting status updates, leaving the GUI stuck showing `"AlphaCode is typingâ€¦"` for well over an hour. Consecutive pre-response transport failures are now capped at `MAX_CONSECUTIVE_CONNECT_ATTEMPTS` (4) while preserving the full streaming retry budget for HTTP 5xx/server errors. The stream now emits `ConnectionPhase::Retrying` and `StatusDetail` before each wait, and the GUI bridge exposes `live_status_detail` in `live_status` and `status` snapshots so the conversation pane shows the live retry state (plus a **Switch Model** shortcut) until output arrives or the turn finishes.
- **AWS Bedrock is no longer auto-selected or advertised as available in builds without `--features bedrock`.**
  Default release builds omit the optional AWS SDK (`--features bedrock`), but previously `startup`, `auth_refresh`, `AuthStatus::has_any_available`, and local model catalog routes still treated detected AWS credentials as an active Bedrock provider â€” auto-routing users into `alphacode was built without AWS Bedrock support (feature 'bedrock' disabled)`. Added `BedrockProvider::is_compiled_in()` and `is_available()` so builds without `aws-sdk` skip Bedrock auto-selection, mark static Bedrock routes unavailable with the disabled-feature reason (while preserving remote-hydrated TUI catalogs), surface that reason in `auth doctor`, CLI `login bedrock`, and GUI `connect_gate`, and fall through cleanly to other configured providers.
- **Logging out of AWS Bedrock now clears saved profile and region entries in `bedrock.env`.**
  Previously `logout_login_provider` removed only `AWS_BEARER_TOKEN_BEDROCK`, leaving `ALPHACODE_BEDROCK_PROFILE` and `ALPHACODE_BEDROCK_REGION` behind so Bedrock remained detected as available after logout. `auth doctor` also now attributes `ALPHACODE_BEDROCK_PROFILE` stored in `bedrock.env` instead of reporting it as unconfigured.
- **Bedrock unit tests no longer leak fake credentials into `%APPDATA%\alphacode\bedrock.env` on Windows.**
  Sandboxed the remaining `alphacode_provider_bedrock` tests with `ALPHACODE_HOME` instead of `XDG_CONFIG_HOME` (which `dirs::config_dir()` ignores on Windows).

## [1.1.47]

### Improved

- Long conversations and large tool outputs use lower-cost request snapshots and bounded request preparation, reducing repeated transcript copying while preserving the session history.
- Context management now compacts before requests exceed the safe working limit, waits for in-flight summaries before dropping history, and applies emergency limits without blocking async workers.
- Agent turns share a process-wide limit for parallel read-only tools, preserve goal progress across turns, and keep streaming and non-streaming continuation behavior aligned.
- Overnight runs persist follow-up checkpoints, resume safely after interrupted turns, and stop with a clear status when work stalls, errors repeat, or a safety budget is reached.
- Provider catalog refreshes back off after failures and rate limits, refresh promptly after login, and keep configured local providers visible while their model lists load.
- The model picker sanitizes stale provider routes and handles catalogs from local OpenAI-compatible servers more consistently.
- TUI rendering and markdown selection preserve copyable source for math and blockquotes, handle streamed reasoning and partial markup more reliably, and keep layout stable across narrow views and remote updates.
- GUI provider connections validate single-line settings, manage authentication input through the bridge, and handle provider auth changes without stale UI state.

### Fixed

- Repeated successful file reads no longer resend identical large results when a request is over budget; oversized requests preserve error results and retain useful excerpts from successful output.
- Provider messages omit history-only reasoning traces from request/cache serialization while keeping provider-visible reasoning content intact.
- Local OpenAI-compatible endpoints can start without an optional API key when they reject unauthenticated catalog discovery, and llama.cpp-compatible responses work with additional response formats.
- Provider streaming closes retry waits promptly on cancellation and reports clearer endpoint-specific guidance when local servers are unavailable.
- Anthropic request retries use a fresh connection after transport failures, avoiding reuse of a poisoned pooled connection.
- Overnight continuation state is persisted before follow-up prompts, preventing checkpoint write failures from silently continuing the run.
- Bash exit reporting and investigation tool feedback distinguish informational exits and failed work more accurately.
- Memory retrieval and embedding paths handle bounds and concurrent updates more safely; model catalog cache writes remain complete when reads race a refresh.
- TUI input, model selection, Unicode layout, markdown math/code rendering, and pinned status display cover additional regression cases.

### Validation

- Rust formatting and workspace checks passed, along with focused tests for AlphaCloud startup and assistant text in OpenAI-compatible content-part streams.
- GUI bridge tests passed (286 passed; 2 skipped), and the production frontend build completed.
- Full release validation runs in GitHub CI for the tagged commit.
## [1.1.46]

### Improved

- TUI composer reuses input layout work while editing, with better Unicode
  cursor handling and stable space for session details and task progress.
- Session tasks have a single home in the TUI Session panel and a compact GUI
  summary, reducing duplicate task displays in the conversation.
- GUI streaming coalesces follow-scroll updates, preserves history reading,
  and avoids rerendering the composer for elapsed-time updates.
- Large tool outputs use bounded pages with exact-text search, keyboard
  navigation, line wrapping, and focus restoration. Output controls adapt to
  narrow windows and high-contrast displays.
- Workspace file suggestions reuse short-lived requests and normalized paths;
  switching workspaces invalidates cached listings.
- Tool repetition tracking reuses input hashes, and logging avoids unnecessary
  formatting when disabled.

### Fixed

- Provider streaming defaults to 30 attempts, with a fresh recovery budget
  after each successful response. Exhausted request budgets no longer trigger
  a second nested busy-retry loop. Cancelling a stream interrupts retry waits.
- Todo updates accept `not_started` and `not_tried` as pending tasks, including
  equivalent space-separated and hyphenated spellings.
- Follow-up work can reopen a completed task plan without resetting turn budgets.
  Failed task-list reads no longer appear to clear the plan.
- Task displays and tool output retain session context more reliably during
  remote updates and streaming.

### Validation

- Local checks, tests, benchmarks, and compilation were skipped at the user's
  request. Publication uses the repository's GitHub CI and release gates.
  Performance improvements have not been benchmarked locally for this release.

## [1.1.45]

### Fixed

- **Hunt coverage could never close, and no class was actually tested.** The
  class Ã— asset planner emitted every job with a tool name that is not a
  scanner binary (`skill_manage`), so the executor failed each one with "tool
  not found and no fallback". A failed task is never marked completed, so
  `stop_decision` could never report `surface_exhausted`: the run ended
  claiming outstanding work forever while not one class had been probed.
  Agent-directed work now has its own kind (`agent_hunt`), is excluded from
  probe selection, phase pending counts and `pending_tasks`, and is published
  to the reasoning agent as a ranked work list by `agent_worklist` â€” in the
  CLI output and in `--json`. Total work is bounded at 512 jobs so a long recon
  cannot grow the graph without limit.
- **The report and the stop decision could disagree about coverage.** The
  report's checklist section built its own accounting (execution coverage plus
  findings) while the stop decision additionally folded in gap-audit cells, so
  a class closed by a control-ledger verdict counted as reached for the stop
  decision and still rendered as untouched in the report. All three consumers
  â€” stop decision, report, matrix planner â€” now share one accounting function.
- **Source-only assessments had no honest disposition.** A reviewed class could
  be recorded as `tested_holds` (overstating it as runtime proof) or left
  `unreached` (understating it as never examined). The gap audit gains
  `source_only`, which closes the class while its disclosure states that
  runtime behaviour was not exercised.
- `investigation` action `plan`: a mismatch between `expected` and
  `experiment.expected_secure_behavior` now says the rule is an *exact string*
  comparison, prints both values, and names the cheapest fix. The old message
  ("must agree") read as "make them consistent in meaning", which produced
  reworded-but-still-different retries.
- Phase artifact refusal now names the current phase and the artifacts that are
  writable in it, instead of a bare "artifact not declared for current phase".
- Bug-bounty `report.md` gains an explicit **Blocked / Negative Results**
  section with per-disposition lines (`RULED OUT`, `NOT TESTED`, `BLOCKED`,
  `FOLLOW-UP`), so a correct negative reads as a result instead of an
  incomplete answer.
- **Findings could be confirmed under a class whose required proof was missing.**
  `Finding::advance` now runs the class-proof gate before entering
  `confirmed_finding`. Presented artifacts combine first-class
  `Finding::proof_artifacts`, a baseline-derived `Differential`, and legacy
  `proof_artifact:<kind>` tags/notes, so a verified proof of *something* no
  longer auto-confirms a class whose own artifact (for example another actor's
  object for IDOR/BOLA) is absent. Checkpoints written before the field existed
  still load and keep their tag-based behavior.
- **Filesystem tool errors now name the path they actually tried.** `read`,
  `write`, `edit`, `multiedit`, `patch`, and `apply_patch` prefix failures with
  the requested path, the effective path after joining the working directory,
  and that working directory, so a wrong path prefix is self-correcting instead
  of an opaque "path not found".
- **Reduction-only tool output is lossless again.** The `reduction_only` stream
  filter skipped the size caps but still dropped short/noise lines and merged
  repeats, which silently rewrote shell diagnostics and could delete the line
  that mattered. It now preserves every line (only runs of blank lines are
  collapsed), so the body stays consistent with the appended exit status.
- Transcript previews truncate without splitting Unicode or dropping
  significant whitespace; TUI authentication status pads by terminal display
  width; the GUI composer no longer rewrites unchanged drafts every 250 ms; and
  reduced-motion users get a static progress indicator instead of a slowed
  spinner.
- Swarm `auto` model selection: defensive fallback treats leaked `auto` sentinel (requested/configured) as coordinator inheritance instead of attempting a nonexistent literal `auto` model, keeping swarm spawning automatic with the configured/active provider.
- Swarm tool action normalization: added common spawn aliases (`spawn_agent`, `create`, `create_agent`, `new_agent`) to reduce avoidable action dispatch failures.
- Browser tool timeouts: raised default `evaluate` timeout to 30s (was 10s) and added 45s default `timeoutMs` for `snapshot`/`get_content` to prevent premature bridge-side timeouts on slower pages.

### Performance

- **Batching independent shell checks now actually runs in parallel.** The
  bash execution classifier accepted only a *single bare* command, so any real
  diagnostic â€” a pipe, a `&&`, a trailing `2>/dev/null` â€” was classified
  `Mutating` and serialized, even though the scheduler runs a read-only run
  concurrently. The classifier is now pipeline-aware: a command is read-only
  when every segment it runs is an allowlisted program. Command substitution,
  subshells and redirection to anything but `/dev/null` remain disqualified,
  and build tools stay mutating (`cargo metadata` executes build scripts), so
  misclassification still costs parallelism and never safety. A batch of ten
  `grep â€¦ | head` checks is one round-trip instead of ten.
- Swarm spawn fan-out: reduced spawn stagger delay from 400ms to 120ms (adaptive rate-limit backoff retained) for faster worker saturation.

### Stability

- **Two full-suite flakes were cross-test leaks of process-global state, not
  product defects; both are fixed at the source.** Each passed in isolation and
  failed only in the full-suite order, so a green local run said nothing about
  them.
  - `openai_model_routes_cover_oauth_api_and_no_auth_state_space` reported
    `routes: [("openai-oauth", false)]`. The runtime provider/model
    unavailability maps are process-global and keyed by *account scope*, and the
    production clears are scope-filtered on purpose â€” so a marker a sibling test
    recorded under another account scope survived every later scope-filtered
    clear. The route that should be `openai-oauth, available` then rendered
    `false`. Adds `clear_all_runtime_unavailability_markers_for_tests` (all
    scopes, no account filter) and calls it on entry and exit of the provider
    test harness.
  - `bash::utf8_truncation_tests::timed_handoff_keeps_result_and_wakes_agent`
    failed at `expect("task remains available")`. The process-global background
    manager latches its task directory from `ALPHACODE_RUNTIME_DIR` once;
    sibling server tests point that variable at a `TempDir` and drop it, and the
    drop could delete this test's status tree between the synchronous initial
    write and a later `status()` read. The test now takes the same `lock_test_env`
    global those tests hold, closing the window without weakening the assertion.

### Added

- **The class sweep now spans the full WSTG-width universe (37 â†’ 102 classes).**
  A hunt can only close what it accounts for, and the shipped checklist named
  ~30 classes, so the majority of a program's attack surface â€” write-side BOLA,
  mass assignment, command/LDAP/XPath/expression-language injection, the modern
  framework surfaces (Next.js Server Actions, RSC, tRPC, gRPC, WebSocket/SSE
  authorization, GraphQL introspection/batching/subscription authz), the
  auth/session lifecycle (session fixation, token entropy, SAML/SCIM/device-code,
  step-up and email-verification bypass, WebAuthn origin binding), file/archive
  handling (zip-slip, PDF SSRF, presigned-URL scope, object storage), and the
  disclosure classes (debug endpoints, source maps, backup artifacts) â€” was
  never on the ledger at all. The checklist is now 102 classes, each carrying its
  minimum honest probe **and its technique/bypass families**, so the agent's
  breadth-first first pass covers them. `vuln_class_for_task` matches a
  class-matrix task id (`matrix_<slug>_<asset>`) against the shipped slugs by
  longest prefix, so a newly added class maps without a hand-maintained alias and
  the coverage gate can close instead of pinning on an unresolvable cell. The
  per-call class-matrix cap is raised above the class count (`64 â†’ 160`) so one
  call plans every class on the asset it considers instead of rotating two
  classes across a multi-asset inventory, and the agent-worklist ceiling is
  raised (`512 â†’ 2048`) so a real program's asset inventory is not truncated.
  Each (asset Ã— class) job also carries its class's **technique** â€” the
  checklist probe â€” in its description, so the breadth-first sweep hands the
  agent the method, not only the class name, and the instruction cannot drift
  from the checklist the coverage gate reads.
- **One clue now escalates into a sibling-class sweep, not a single retest.**
  The findingâ†’follow-up rule table had four entries (IDOR, XSS, SQLi, SSRF);
  a confirmed CORS misconfig, cache signal, open redirect, exposed panel,
  leaked secret, or GraphQL surface produced no follow-up at all, so the hunt
  never widened from the clue. The table now covers the mechanism-to-sibling
  escalations a professional sweep runs â€” redirectâ†’OAuth, CRLF, CORS, cache,
  traversal, takeover, default-login, JWT, GraphQL, upload, artifact
  discovery, secret harvest, desync and container surface â€” each naming a
  supported scanner binary and carrying `derived_from` lineage. Hardening
  classes (missing headers, TLS posture) deliberately do **not** escalate:
  they are not leads, and spending sweeps on them buries the real queue.
- `CellState::source_only` and its disclosure: source review is recorded as
  coverage of the reviewed path, with the limitation stated.
- `HuntPhase::as_str`, so phase messages name the phase exactly as
  `investigation status` does.
- `bugbounty` publishes an `agent_worklist` (ranked by class impact ceiling) in
  the human and JSON outputs, with the command that hunts it.
- `recon-deep` documents the raw-file URL patterns for GitLab (`/-/raw/`) and
  GitHub (`raw.githubusercontent.com`), and when to clone instead of fetching
  per file.
- **Evidence confidence, Bugcrowd priority, and fail-closed verification.**
  `alphacode_security_core` gains a shared `EvidenceConfidence` taxonomy
  (Confirmed / Strong Evidence / Inconclusive / Informational / False Positive),
  a `verification_gate` that answers the mandatory boundary/request/response/
  control/reproduction/attribution questions before calling an impact
  confirmed, and a Bugcrowd P1â€“P5 classifier that never rates unconfirmed
  evidence above P5, respects program exclusions/overrides/caps, and records
  its demonstrated-impact factors. The existing severity engine is unchanged;
  the new classifier is additive.
- **GraphQL and SSRF evidence adjudication with regression corpora.**
  `graphql_evidence` adjudicates introspection, depth/complexity, field
  suggestions, batch, APQ, field/mutation authorization, and data-access probes
  from recorded facts; `ssrf_evidence` requires target-side request proof and
  separates server callbacks from client-side behavior. `swapcard_fixtures`
  ships the nine-fixture Swapcard regression corpus plus ten false-positive
  traps, with expected outcomes asserted in tests.
- **Assessment and submission reporting.** `AssessmentReport` routes every
  candidate by confidence (only confirmed P1â€“P4 findings enter the confirmed
  section, sorted by priority), renders unverified leads with missing evidence,
  informational observations, ruled-out and inconclusive tests, and a coverage
  matrix. `render_submission` produces the nine-section platform submission
  format and refuses unconfirmed, incomplete, or P5-but-confirmed input instead
  of emitting an empty template.

## [1.1.44]

### Added

- `investigation` action `audit`: re-reads the durable engagement record (the
  checkpoint, the exported `FINDINGS.md`, the recorded receipts and the
  installed policy) and reports where they contradict each other â€” a stale
  ledger, a confirmed finding that no longer passes the production
  finalization gate, a negative without a live positive control, an unusable
  evidence receipt, or traffic observed outside the operator's scope. The
  audit reuses the real gate rather than a copy of it, never upgrades or
  downgrades a claim, and writes `audit.json`/`audit.md` beside the ledger so
  the integrity state survives the session. `export` runs the same audit.
- `investigation` action `finding_template`: prints a complete, serde-valid
  `Finding` bound to a lead, so the shape is learned once instead of one
  "missing field" error per call. A malformed `finding` now answers with that
  same template instead of the next field name.
- `investigation` action `receipts`: lists every recorded tool receipt with its
  usability, so an executed receipt is attachable on the first try. A refused
  `attach` names the closest receipts instead of failing with a bare "unknown
  tool receipt".
- `investigation` action `scope`: prints what the session is authorized to
  touch and how it is paced, so a pacing refusal can state the grant's actual
  rate, concurrency and expiry.
- `todos_updated` server event: a remote client's todo panel updates as the
  turn runs. It previously showed only the session's first snapshot because a
  client does not own the server session's todo file.
- Engagement audit of the durable record before reporting, and an explicit
  `refresh_findings_ledger` repair path that only ever rewrites the canonical
  rendering of the state being audited.

### Performance

- TUI KV-cache request signature: one projection and one encoding per message
  instead of two projections and three encodings of the whole transcript on
  every API call. The exposed hashes and lengths stay byte-identical to the
  previous computation.
- `rawhttp` no longer clones and walks a large tool input just to re-check that
  it is already an object.

### Changed

- Probe pacing defaults to 10 requests/second with a burst of 20, and the probe
  pool default grows from 6 to 32 slots. An operator's declared `max_rate_rps`
  still caps pacing exactly; this only raises the default for a host with no
  declared rate.
- Proof retention keeps 64 KB of a body (was 8 KB) and standalone reproduction
  capture keeps 1 MB per stream (was 256 KB).
- An experiment plan's `attempt_budget` may reach 254 through the tool schema
  (was capped at 32). The core already accepted 254; `255` stays reserved as the
  rejected "unbounded plan" sentinel.

### Fixed

- `get_content` text/markdown extraction panicked on any page that placed a
  multi-byte character across the 4 KB head boundary â€” every CJK or emoji page
  aborted the call. The head is now cut on character boundaries.
- `httpflow` `compare_actors` compared the display-capped, script-stripped body
  and treated a missing marker as `false`. A canary past the 8 KB display cap
  therefore read as absent inside the very control that proves a boundary. The
  differential now reads the full raw body and reports `null` when it was cut,
  so incompleteness is never mistaken for absence.
- The TTL watchdog ignored float lifetimes, OAuth `expires_in`, and numeric
  string epochs, so an expiring session copy could go invisible â€” the exact
  failure the watchdog exists to prevent. Accepted forms now include integral
  floats and numeric strings.
- `investigation` `next` ranked only discovered/hypothesized/supported/
  investigating leads, so a blocked or inconclusive lead vanished from
  selection even though `plan` and dispatch both accept it. The agent saw
  `null`, concluded it was out of leads, and stopped with recoverable work
  left. Recoverable leads now rank ahead of the default selector.
- Malformed provider tool streams (arguments that are not a complete JSON
  object, a message that ends mid-tool-call, or tool markup leaked into
  reasoning) are classified as recoverable and retried with a reminder that
  names the defect, instead of being silently dropped. Detection works across
  arbitrarily split reasoning deltas.
- A provider cooldown longer than the transport's short wait no longer ends the
  turn. The turn waits on a cancellable sleep that keeps the stream alive and
  surfaces "Provider cooldown: waiting Ns", so a remote stall guard stays quiet
  and the user can still cancel.
- `rawhttp` accepts headers as an ordered `[[name, value], ...]` list or as a
  `{name: value}` object, and rejects malformed headers without coercion.
- The bash tool disables MSYS path conversion for the shell it starts. Git
  Bash rewrote arguments that looked like POSIX paths (`/e/â€¦/id` became
  `E:/â€¦`, a query string became a `C:/Program Files/Git/â€¦` path), so HTTP
  probes silently hit the wrong URL and returned bogus 400s.
- `background` recreates its task directory and restores its privacy when the
  directory is removed underneath a live manager, instead of losing a finished
  task's only readable state.
- The findings ledger writes the machine-parseable `FINDING:` line for each
  promoted finding. Scorers and downstream tools read `FINDINGS.md`, and a line
  that existed only in memory was never emitted.
- `bugbounty` is accepted as an alias of `bug-bounty`, and `token` as an alias
  of `print-token`; the documented spelling previously failed to parse.
- Tool-argument errors report a schema-derived minimal shape (never a caller
  value), and an unknown enum value is reported with a bounded, escaped preview
  instead of echoing an unbounded document into the transcript.
- `ImpactDescription` fields are individually optional, `auth_context` defaults
  to `unknown`, and `DedupCandidate::code_path_shared_confirmed` defaults to
  false, so a partial payload no longer fails the nested parse for a defaulted
  field.
- The coverage ledger states its WSTG row accounting: a hunt that records
  class-level results no longer reads as full per-row coverage, and untested
  rows are named silent rather than passing.
- `scripts/check-source-hygiene.py` reported two problems on an otherwise clean
  tree: a stray Windows-1252 byte made
  `docs/engineering/adaptive-hunting-harness-2026-11-14.md` invalid UTF-8, and
  the DOMPurify-sanitized Markdown serializer in the desktop UI was flagged as
  an unsanitized `innerHTML` sink. Both are fixed, so the repository preflight
  exits clean.

### Release validation

- Publication is gated on CI for the exact tagged revision, signed Windows
  artifacts, archive/checksum verification, and clean-install checks.

## [1.1.43]

### Added

- `recon_js` tool: fetch a client bundle and inventory its API paths, hosts,
  query parameters, feature flags and state-changing verbs in one call, with
  `follow_chunks` to walk the chunk set an SPA references. Backed by a real
  JavaScript lexer, so comments, regex literals and template substitutions are
  no longer read as string content. Routes built from variables are reported as
  placeholder prefixes rather than as fetchable paths.
- `investigation` `action: "authorize"`: install engagement scope from inside a
  session using an operator-issued grant (`alphacode bugbounty --print-token`).
  The grant records exactly what is authorized; a request may narrow it but
  never widen it, and the token must match. This is the in-session operator
  channel that was missing â€” previously a hunt started from a bare session could
  not install scope at all.
- `agents.output_language` / `ALPHACODE_OUTPUT_LANGUAGE`: pin the language the
  assistant writes in. The pin is in the system prompt and is checked against
  completed reports; text in a script the declared language does not use is
  reported with the tokens to rewrite. Code fences, inline code, quotes, URLs
  and paths are exempt. Unset follows the operator's own language.
- Report shape check: a section headed as findings that contains no `FINDING:`
  line is rejected before the claim gate with a message naming what to add,
  including the `## Blocked / negative results` alternative.
- `positive_control_evidence` on recorded experiment attempts. A `contradicts`
  outcome now requires the exchange that proves the tested path was reachable;
  without it the attempt is recorded `inconclusive` with a cause, so a negative
  about a 404, an expired session or a WAF page is never counted as a boundary
  that held.
- GUI: provider auth/banner state is handled by one shared module
  (`utils/providerAuth.ts`) used by both the app banner and the settings modal.
  The provider connection backend now emits a real `waiting_input` phase for
  manual-paste, `--no-browser`, numbered-menu and Enter prompts, with a
  running-flag guard so buffered output cannot leave a stale prompt.
- Structured hunt methodology: recon pipeline, OWASP WSTG coverage rows, auth
  matrices, oracle fuzzing, and the coverage-checklist and hunt-artifact
  persistence that make a hunt resumable.
- Bash command risk: detect unquoted relative-path query strings (for example a
  loop over `path?a=1&b=2`), not only absolute `http(s)://` URLs. The URL safety
  gate was missing the most common way a shell loop builds a query.

### Performance

- Desktop transcript merge: align the server window against local history with
  a bit-packed decision tape partitioned into bounded blocks, instead of a
  per-pair matrix. An unchanged 40-row window over 10,000 local rows drops from
  ~33 ms to ~0.38 ms p95 in the bundled paired benchmark; appended rows improve
  from ~41 ms to ~30 ms. These are synthetic merge-CPU samples, not end-to-end
  render or provider latency.
- Desktop transcript merge: skip the alignment walk entirely when the window
  already matches the local tail, and dedupe repeated snapshot IDs so a
  corrected row cannot produce duplicate React keys.
- Desktop follow-scroll: coalesce message, resize and image notifications into
  one pending follow per frame, and never enqueue a follow while the transcript
  is switching chats or the reader is searching.
- Desktop toolbar: keep title, find and the menu trigger on the surface; move
  copy/rewind/compact/new-chat into one keyboard-accessible menu, and make Find
  fit narrow widths with thumb-sized controls.
- Terminal search: compute display columns from a reused grapheme cursor
  instead of allocating a per-scalar cell map for every mixed-width line, and
  skip geometry entirely for printable ASCII.

### Changed

- The terminal model picker shows filtered totals and keeps the reset shortcut
  visible above long searches, even in short windows.
- Chat starter cards now adapt to the available pane width. Long workspace and
  model names fit inside the welcome screen.
- Empty sidebar searches offer a single action to clear text and favorites filters.
- The desktop command palette announces result counts, highlights keyboard
  selection, and restores search focus after category changes.

### Fixed

- Ignore late replies to cancelled previews and superseded chat resumes.
  Release pending preview requests when the preview closes.
- Keep model selection stable when sorting, handle short and Unicode session
  IDs in the info screen and preserve Unicode worker output across commits.
- Enter in the command palette follows the highlighted result. Exact slash
  commands appear first within the selected category.
- Info widgets no longer blink out and reappear. A widget whose data dropped
  for a frame or two lost its slot, so the next frame docked a fresh instance â€”
  visible as the panel disappearing and coming back. Anchored (flow) widgets now
  hold their slot for the same bounded window a squeezed slot gets, and the
  pinned panel reserves the rows of a momentarily-absent widget so the stack
  below it does not jump. A widget that really is finished still frees its space.
- The bash URL-safety gate now catches the shape a recon sweep actually writes:
  an unquoted path with a multi-parameter query, for example a loop over
  `/api/usage?start=2&end=3`. `&` is a control operator, so the tokenizer split
  the query apart and no token contained the defect; the command still reached
  the shell and died with `syntax error near unexpected token '&'`. The raw
  command text is now scanned for that split, while quoting, `&&`, background
  jobs and shell arithmetic stay unaffected.
- `recon_js` is registered with the scope gate, so a fail-closed engagement
  applies the same allowlist and pacing to the bundle miner that it applies to
  `webfetch`. It was previously able to egress to any host.

## [1.1.42]

### Changed

- Speed up model picker searches and avoid repeated string copies during
  local and remote refreshes.
- Trim unused dependency features, add an optional compact build profile,
  and record release build timings and executable sizes in CI.
- Re-arm run-mode stall recovery when session progress advances, with consecutive
  no-progress and hard total resume limits.
- Carry operator-declared run scope and incrementally export the findings ledger.
- Deliver bounded security hunt briefs with capability/reference discovery,
  durable goal and coverage state, blocked/rejected findings, and proof-aware
  reporting and completion gates.
- Add bounded HTTP race requests and multipart request building, and preserve
  hunt evidence through compaction and archival retention.
- Reuse unchanged desktop tool snapshots and completed tool cards while responses
  stream, avoiding repeated serialization of full tool output.
- Borrow session-preview history on TUI redraws instead of cloning the transcript
  and search index before each render-cache lookup.
- Keep browser recovery guidance visible in narrow TUI layouts and desktop error
  cards; expose browser actions and target tab IDs in desktop tool summaries.
- Improve desktop tool-card keyboard controls, output scrolling, and copy actions.

### Fixed

- Restore matching picker entries after backspacing from an empty result.
- Allow explicit selection of AlphaCloud Automatic in remote sessions
  without prompting for credentials on the free route.
- Preserve shell command substitutions in risk-gate tokenization and evaluate
  literal-directory targets without losing unresolved-path safeguards.
- Apply installed engagement scope policies to raw HTTP and shell-interpreter
  network tools, and retain evidence from supported shell HTTP invocations.
- Accept browser `navigate_to_url` and `markdown`/`md` compatibility inputs;
  Markdown requests use readable annotated content rather than a conversion.
- Preserve bounded input-shell output while draining stdout and stderr
  concurrently, preventing noisy commands from growing daemon memory unchecked.
- Recover status polling after a WebSocket send failure and end a failed prompt's
  streaming placeholder without automatically replaying the prompt.
- Detect changed desktop images with equal lengths and suffixes using exact value
  comparisons, without serializing their Base64 contents.
- Install Linux CI and release dependencies from signed Ubuntu sources so an
  unrelated vendor feed's expired signing key cannot block verification.

### Release validation

- Integrates the original run-mode and security-audit work from PRs #180 and #182
  with the UI, browser, streaming, and release preparation in PR #181.
- Publication remains gated on CI for the exact tagged revision, signed Windows
  artifacts, archive/checksum verification, and clean-install checks.

## [1.1.41]

### Changed

- Read several files in multi-path `read` calls while preserving output order
  and reporting per-file failures without aborting the batch.
- Cache normalized workspace paths and model search fields, and defer model
  filtering so search work does not share the urgent input update.
- Avoid schema serialization and sorting when MCP tool lists are unchanged;
  prune removed servers using set membership.
- Avoid replacing identical provider model sets and use shared read locks for
  unexpired model unavailability markers.
- Parse Anthropic SSE with persistent scan/consumption cursors and amortized
  compaction. Valid UTF-8 chunks append without a temporary decoded string.
- Compare desktop response and reasoning text directly instead of serializing
  their full contents into every snapshot signature.
- Preallocate a bounded initial HTTP body buffer from the declared content size.

### Fixed

- Preserve binary HMAC signatures when signing JWTs, and decode URL-safe payloads
  correctly with or without Base64 padding. Forge and manipulate operations
  honor HS384 and HS512 rather than always signing with HS256.

- Stop marking simple read-only `grep`/`rg`/`find`/`cat`/`ls` pipelines ending
  in bounded `head` commands as failures when the producer receives SIGPIPE.
  Preserve other producer exit statuses, downstream errors, and standalone 141.
- Show compact TUI truncation and long encoded-output previews while preserving
  the captured tool output for inspection and copying.
- Recover stalled desktop WebSocket connections after 15 seconds, preserve the
  selected session when reconnecting, and use secure WebSockets on HTTPS pages.
- Atomically persist MCP schemas and secret-bearing connector configuration.
  Invalidate schemas on transport/URL changes and suppress cached tools for
  disabled, project-local, or unsupported servers.
- Terminate parsing of unclosed dynamic skill markers and avoid repeatedly
  copying the remaining skill content while expanding commands.
- Decline equally strong automatic skill intent matches; explicit skill
  mentions continue to take precedence.
- Normalize invalid ambient intervals and reserves, handle zero-token cycle
  estimates, prune old usage on load, and compute averages without a temporary
  vector.
- Bound consecutive blank harness frames and enforce the receive deadline after
  a blocking read returns.
- Preserve multilingual response text and tool arguments when Anthropic streams
  split a UTF-8 character across network chunks.
- Accept CRLF-delimited Anthropic stream events, event fields without a space,
  and multiline data. Drain buffered events after heartbeat comments without
  waiting for another network chunk.
- Reject oversized SSE chunks before extending the reassembly buffer.
- Bound harness NDJSON frames to 32 MiB, including blank lines, so malformed
  peers cannot grow a frame indefinitely. Reconnect after an oversized frame.
- Avoid overflow for unusually large harness receive timeouts and clarify that
  blocking transports must configure their own read timeout.
- Bound non-streaming response body reads to 60 seconds idle and 300 seconds
  total without imposing a total deadline on SSE generations.
- Reject desktop bridge requests above 256 outstanding operations before sending
  more work, with eight reserved slots for Stop. Mutations are never
  automatically replayed by this limit.
- Restrict filesystem skill references to regular files inside the skill's
  directory, reject parent traversal and symlink escapes, and cap reads at 2 MiB.

### Release validation

- Publication requires green CI on the exact tagged revision, all eight platform
  archives, verified checksums, and clean-install checks.
- Windows binaries must pass production signing and Authenticode trust checks
  before this release is published. Missing signing configuration blocks release.
- This release replaces the earlier unpublished source-only 1.1.41 draft at the
  user's request. Previously downloaded source archives may differ.
- Performance gates check the required budgets; no 10Ã— gain is claimed.

## [1.1.40]

### Fixed

- Restore release builds and downloads by keeping the package and lockfile
  versions aligned.
- Show reasoning effort choices supported by the selected model, including
  None where available, and update the control immediately when switching models.
- Show loading states while model and reasoning effort choices are refreshed.
- Render collapsible Markdown sections with their nested prose and code blocks
  instead of failing the desktop production build.

### Changed

- Refine desktop chat message layouts, code blocks, tool cards, and loading
  indicators.

## [1.1.39]

This is the cut that lands the AlphaBench run fixes and the modules the 1.1.38
notes described but that reached `main` only *after* the 1.1.38 tag â€” the
Connectors hub, the bug-bounty proof/provenance core, and the GUI chat-opening
fixes first ship in a release here. It also repairs the CI regressions those
merges left behind, so `main` is green again.

### Added

- **Connectors hub (MCP).** A status store and a probe-before-save flow behind
  a Settings â†’ Connectors surface. Project-local servers are listed but never
  run; copying one into your own config is an explicit action that refuses to
  clobber a connector you already own.
- **Bug-bounty proof discipline.** A classâ†’proof table covers the ten classes
  the AlphaBench run claimed without proof, adding artifact kinds for
  open-redirect landing and rate-limit counts and a stored-XSS proof that
  requires execution for a *different* principal than the author.
- **Flag provenance.** A flag counts only when it appears verbatim in a
  recorded response; slug-shaped values completed from the class name are
  flagged, and an unproven flag claim now fails verification and propagates
  through `Finding::is_reportable` and report verification.
- **Raw HTTP tool.** Full control over the request line, headers and body for
  cases the higher-level tools cannot express.
- **Route session guard.** A session-layer guard with per-route caps, visible
  queueing and a stall circuit breaker, built around the frozen retry core.
- **Seven hunt skills** with per-class request budgets, and a structured
  `FINDING` line as the default output.
- **AlphaBench run fixes.** The browser-bridge installer pins the eight real
  v0.10.1 assets (verified three ways); stall errors are typed and
  `alphacode run` auto-resumes a stalled session up to a bounded number of
  times; the auto-poke tracker counts progress by tokens as well as todos and
  rotates a stuck line before it stops; the GUI renders the images a turn
  produced, and says so when Muse cannot deliver them.

### Changed

- **`webfetch` loopback allowlist.** A fetch may reach loopback only when the
  session's declared engagement scope is user-directed, re-derived on every
  redirect hop. Everything else â€” RFC 1918, link-local, CGNAT, metadata names
  and addresses, mixed loopback+private resolutions â€” stays fail-closed, and
  the allowance never comes from tool input.
- **Plan construction is host-independent again.** Tool-availability binding
  moved out of `initialize`/`repair_plan_for_profile` into a
  `bind_tool_availability` step the run entry points call, so the plan no
  longer depends on which recon binaries happen to be installed.
- **Chat opening and switching.** The GUI opens the last-used chat on startup
  instead of a blank draft, stays on the chat it came from when a switch fails,
  reopens chats the daemon still lists as live, keeps the open chat when the
  workspace folder changes, and removes the flashes and jumps when switching,
  loading and deleting chats.

### Fixed

- **`webfetch` lib build under `-D warnings`.** The fixed-false `guard_target`
  wrapper is used only by the SSRF tests; it is now `expect(dead_code)` under
  `cfg(not(test))` instead of a hard build error in the lib-only CI jobs.
- **Regressions from the merged revival branches.** `copy_project_server` again
  rejects re-copying a connector you already own, and the orchestrator/executor
  test suite is hermetic again (see *Changed* above).
- **Bridge-pin phase-2 test** asserts the live invariant (pins well-formed,
  unpinned assets still fail closed) rather than an empty table.
- **Auto-resume notice** no longer logs the session id (a CodeQL cleartext
  logging finding).

## [1.1.38]

This release folds thirteen concurrent improvement branches into one cut. It is
a reliability and capability release: the agent now detects and aborts stalled
runs, checks its own citations against the files on disk, refuses to burn budget
on identical verification loops, classifies browser `evaluate` failures by cause,
and gains native CAD inspection â€” plus the depth pass on the bug-bounty ladders,
httpflow-first differential testing, and a GUI-wide visual pass.

### Added

- **Native CAD/BIM tools: `cad_inspect` and `cad_dxf`.** `cad_inspect`
  (read-only) parses the open formats with hand-rolled, bounded parsers â€” ASCII
  DXF (layers, blocks, entity counts, dimension measurements, bounds), IFC
  (schema, element counts by class, storeys), STL (ascii and binary), OBJ, and
  SVG â€” treating every file as untrusted data with a 64 MiB cap and nothing
  embedded ever executed; binary DXF and DWG are refused with actionable
  "re-save as ASCII DXF" errors. `cad_dxf` writes deterministic R12 DXF from a
  structured spec (layers with ACI colours; line/circle/arc/polyline/rect/text/
  dimension), validating the whole spec before a byte is written and refusing to
  overwrite unless asked. A bundled `cad` skill family (with `autocad`, `revit`,
  `freecad-blender`, `sketchup`, and `file-analysis` references) documents the
  honest support matrix: native parse/generate for open formats, script
  generation for the licensed apps, and DWG/RVT/SKP/STEP/FBX parsing stated as
  not supported.
- **Run supervisor with stall detection and durable run records.** `alphacode
  run` (plain, capture/JSON, and ndjson) now supervises on *agent progress*
  (token usage, completed turns, activity marks), never socket chatter. No
  progress for `ALPHACODE_RUN_STALL_SECS` (default 180s; 0 disables) aborts the
  turn, finalizes the record as `stalled`, and exits non-zero with a message
  that distinguishes "transport never responded" from "stalled after N turns".
  A per-turn deadline (`ALPHACODE_RUN_TURN_DEADLINE_SECS`, default 3600s) bounds
  trickling turns. Every run writes `sessions/<id>.run.json` (write-then-rename,
  refreshed each poll) so a killed or stalled run leaves partial state on disk
  and the session stays resumable via `--resume`.
- **Citation checking for review output.** `claim_checker::check_citations`
  resolves every `path:line` citation in a report against the file on disk
  (Supported / Contradicted / Unverifiable). A claim whose cited line assigns or
  receives the "undefined" variable is contradicted by its own citation; the
  benchmark's fabricated `NameError` shape is reproduced as a fixture test.
  Contradicted citations are surfaced by name in the quality gate.
- **Verification-budget advisory.** `BudgetEnforcer` tracks identical successful
  repeats (call + output fingerprints, bounded, cleared per turn). From the
  second identical success the tool result carries a "treat the result as
  verified and move on" note â€” advisory only, never a block; a re-run after a
  real change produces different output and the fingerprint misses.
- **Repetition cache and done latch.** A read-only call whose answer is already
  on record this turn is served the recorded result instead of re-executing,
  and a mission-less turn whose todo list transitions to fully completed latches
  into "report only" (turn-start baseline, so a stale completed list cannot
  latch a fresh turn). Both apply on the serial and streaming paths.
- **Bug-bounty hunting depth.** A vulnerability-class coverage checklist ships
  as data (37 classes seeded from the OWASP WSTG and the orchestrator's class
  universe) with a not-tried / tried / confirmed / ruled-out(+reason) ledger, so
  a run report names every not-tried class. Authorization observations gain a
  normalised body hash (volatile tokens, UUIDs, timestamps and long hex values
  normalised out) so matrix cells are comparable across principals, with the
  systematic roles Ã— objects procedure in `hunt-idor`. Per-hypothesis wall-clock
  time boxes park an exhausted hypothesis as inconclusive-with-reason, never as
  a negative. The evidence contract (exact request, response excerpt, replay
  command, affected principal) promotes to the findings-lifecycle gate.
- **Juice Shop capability ladders.** `hunt-jwt` gains a completion ladder
  (inventory â†’ alg=none â†’ RS256â†’HS256 confusion â†’ kid manipulation â†’ claim
  forgery proven at state level â†’ coupon path end to end); a new
  `hunt-anti-automation` skill maps gates and reuse; `hunt-business-logic` gains
  workflow state chains with a per-actor ledger; `hunt-xss` gains the real-
  frontend path (driving the browser tool, hash-fragment delivery, in-page
  verification); `hunt-xxe` gains an expansion-DoS tuning ladder that stays
  bounded-proof only in production; and the main skill gains hidden-surface and
  input-validation procedures plus environment-bound classification (a wall is
  ruled out with the exact missing prerequisite named, never reported as
  "tested, nothing found").
- **Environment-bound and input-validation coverage classes.** The coverage
  checklist grows to 37 classes with `anti-automation`, `hidden-surface`,
  `input-validation`, and `environment-bound`; the main skill rules a class out
  with the missing prerequisite named (a Web3 proof needs a chain/RPC key, an
  LLM-target proof needs the target-side endpoint) instead of recording an
  untested class as a negative.
- **`gate_corpus_tests.rs`.** The destructive-command classifier's benign/held/
  catastrophic corpus now lives in the repo, so future gate changes are scored
  against a measured baseline rather than ad-hoc probes.
- **`httpflow set_auth`.** A bearer or API credential can be stored per session
  and origin (read byte-exact from `auth_token_file`, never echoed) and attached
  to later same-origin requests.
- **Browser â†’ `httpflow` session import.** A new `import_cookies` action seeds a
  named session from cookies captured outside the tool â€” `import_cookies`
  name/value pairs and/or a raw `cookie_header` â€” bound to the origin of `url`
  with the same (owner, session, origin) scoping the tool's own `Set-Cookie`
  captures get, and never echoed back. A browser `get_cookies` call records the
  requested `cookie_domain` filter on the result so the local filter always
  applies even when the bridge does not echo that metadata.
- **XSSI-normalised responses.** An httpflow body framed with the Google-style
  XSSI prefix (`)]}'` plus a line break, comma variant included) is displayed
  with the prefix stripped and a note giving the prefix length, so a framed JSON
  response parses without hand-editing inside browser eval. Non-XSSI bodies are
  byte-unchanged, and similar-leading bytes without a following line break are
  not treated as framed.
- **CAD uploads from the GUI composer.** Files picked in the desktop chat are
  saved through a chunked `save_upload` bridge call and attached to the turn as
  path references, so a large model file no longer has to be pasted as text.
- **Queued steers are visible and chat switching keeps live state.** A steer
  typed while a turn is running appears in the transcript in order, and switching
  away from and back to a chat no longer drops the in-flight turn or its queue.
- **Session picker and GUI index stay cheap as history grows.** The TUI session
  picker loads and filters incrementally, and the desktop index syncs a summary
  sidecar instead of re-reading every session on open.
- **Connectors hub.** MCP servers get a status store, a probe-before-save flow,
  and a Settings â†’ Connectors surface.
- **One bidi pipeline for every TUI surface.** Arabic/RTL shaping is applied by a
  single pipeline across the transcript, composer, and dialogs, with the Alphax
  Free context window raised to 2M and auto-compaction at 256k.
- **Sidebar focuses the current folder.** The desktop sidebar now centres on the
  folder you are working in â€” a header with the folder name/path and an actions
  menu, chats split into Pinned / Today / Yesterday / Previous 7 days / Older,
  and a folder switcher popover for the other folders plus "Open folderâ€¦".
  Searching still spans every folder. Contributions from @iiMrDark; its new
  strings go through the shared `en`/`ar` dictionaries rather than inlined
  per-component pairs.
- **Provider logos and a provider filter in Settings.** Account and provider
  rows show a bundled monochrome logo (masked so it follows the theme text
  colour) with a first-letter tile fallback, and a search box filters providers
  by name or id with a clear button, a "Connected only" chip, a shown/total
  count, and a no-match notice. Logos are local assets â€” never a CDN. Also from
  @iiMrDark (#146).
- **httpflow-first differential testing.** The `bugbounty` skill now requires
  differential-authorization comparisons to run through established httpflow
  sessions (one named session per actor) rather than browser-eval `fetch()`, with
  the browser named as the fallback and its structural failure modes stated; a
  differential class counts as `tried` only when the comparison ran through
  sessions. `findings-lifecycle` gains the six-field PROBE record for every
  negative or refuted result; `hunt-idor`, `hunt-auth-bypass`, and `recon` carry
  the matching session-establishment steps.

### Changed

- **Browser `evaluate` failures are classified by cause.** A conservative
  pre-flight balance scanner (string/template/regex/comment aware) fails
  definitely-broken scripts client-side as `[eval-error: syntax]` before they
  are sent; a script that is balanced on its own but breaks in the bridge-
  wrapped form is tagged `[eval-error: bridge]` (a wrapping/parser limit, not a
  syntax error). Classification reads a comment-skipping view so comment-leading
  and regex-leading expressions take the return-wrapped path, and every eval
  failure preserves the full original message.
- **Destructive-command gate stops over-firing.** The classifier now resolves
  `$ALPHACODE_SCRATCH_DIR` and `TMPDIR` (a poisoned value is expanded and
  graded, never exempted), skips `dd`'s `if=` read as a target, and tracks `cd`
  segments for resolution while grading against the session's directory. The
  in-repo corpus went from 21/32 to 36/36 correct with zero catastrophic misses.
  The Prompt reason names the concrete targets, the refusal names the held
  command, and the bash tool schema asks the model to include a substantive
  `justification` on the first attempt.
- **`open` recovers common argument aliases.** `url` and `path` are accepted as
  serde aliases for `target`; the missing-required error now names the keys that
  were received (never values) so a near-miss field name is visible; the tool
  description states plainly that it opens files in desktop apps and is not the
  browser tool's navigation.
- **One severity vocabulary and token discipline in the GUI.** A new
  `--ac-sev-{critical,high,medium}` scale in both themes, plus `--ac-info-border`
  and `--ac-on-danger`, is applied to the vulnerability alert and recon
  dashboard; `--ac-term-*` terminal-chrome tokens replace hard-coded pastels in
  the terminal card and payload inset; and the diff viewer rides the existing
  `--ac-diff-*` tokens. ToolCard and ReconDashboard are guarded by a test that
  bans hard-coded hex so palette tints cannot creep back. The pinned todo band
  default is locked off with a regression test.
- **Settings and the GUI modals rewritten.** The Settings dialog has a fixed
  height, grouped navigation with a search box (Enter jumps to the first match;
  Escape clears before it closes), and reworked Providers/accounts, Usage &
  health, Appearance, Workspace, and Memory & schedule sections on one quiet
  field and button language; the command palette, tools catalogue, model picker,
  command input, rewind, and quick-open dialogs share the same neutral style.
  Icon-only buttons keep accessible names, provider rows and tool cards use
  `aria-pressed`, labels are linked with `htmlFor`, and user-supplied names are
  wrapped in `<bdi>` for RTL. Behaviour and handlers are unchanged.
- **Parallel tool calls are spelled out in the system prompt.** The prompt now
  instructs emitting all independent calls in one response (they execute
  concurrently; serialising them multiplies round-trips and input tokens).

### Fixed

- **Imported Claude Code sessions find their workspace.** A session whose
  recorded directory no longer exists no longer surfaces "Workspace directory
  not found"; the listing bounds its working-directory probe and resolves it once
  per project.
- **"Remove from list" removes the folder.** The sidebar action now hides the
  workspace immediately instead of leaving it in place.
- **`-D warnings` is clean across the merged tree.** The DXF parser's nested
  `match`es were collapsed to let-chains, and the clippy gates the individual
  branches failed on CI (dead `record_path`, redundant closure, collapsible
  `if`s, a nested `match` with `expect()`) are fixed in their own branches.
  The `bash` command and `httpflow` `action` descriptions were compressed back
  under the 100-token per-parameter cap without losing the POSIX/forward-slash/
  prefix guidance or any action name.
- **String-typed tool arguments no longer kill a call.** A provider that emits a
  boolean or numeric argument as a JSON string (`"True"` for `true`, `"100"` for
  `100`) used to fail deserialisation outright, because `serde_json` is strict
  and the lenient coercion helpers were only applied to some fields. The helpers
  now cover every exposed boolean/numeric tool field across 55 tool-input files.
  An optional field that is absent, null, or an empty string still deserialises
  to `None` (three fields that gained a custom deserialiser without
  `#[serde(default)]` â€” `bash.auto_background`, `HashcatInput.mode`,
  `investigation.max_cost`/`max_risk` â€” are fixed), and a genuinely invalid
  value (`"banana"`) is still rejected rather than silently becoming `false`.
- **A held destructive command reads as an action, not a wall.** The destructive
  gate's hold ("re-issue with a substantive `justification`â€¦") had no concise
  row summary, so the TUI tailed its explanation into an 80-character fragment
  (`â€¦ /tmp/x â€” outside the working directory.`) that read as an unexplained
  refusal. It now summarizes as `held for justification Â· re-issue the same
  command with one`, matching the sibling denial's `blocked: protected path`
  wording.
- **Image generation uses the active provider, not only OpenAI.** `image_generation`
  was hardwired to OpenAI's images API and failed with "needs an OpenAI image API
  key" even when the selected model could produce images. It now resolves a
  backend at call time: the active OpenAI-compatible profile (the free tier,
  NVIDIA NIM, DeepSeek, a custom endpoint, â€¦) is used first â€” its own API base,
  key, and model â€” via a `modalities: ["image","text"]` chat request, and only
  when no compatible route exists does it fall back to `OPENAI_API_KEY`. The
  response parser accepts either wire shape (an `images/generations`
  `b64_json` payload, or an image data-URI anywhere in a chat response), and a
  backend that returns no image still produces no placeholder file.
- **A held blocking `bg wait` no longer races its completion.** `update_delivery`
  persisted the new `wake` flag to the status file before it told the running
  task, so a blocking wait that disarmed the wake could observe the disarmed
  file and release the task while the task's finalize still read the stale
  `wake=true` â€” republishing the wake and double-reporting the completion on
  loaded runners. The live task is now updated first, and a regression test
  pins the ordering.
- **`alphagrep` no longer rejects a mode name passed as `type`.** A model that
  sent `{"type":"find"}` (or `trace`) as the file-type filter got a bare
  "unknown file type" failure. The intent is now recognised: the call adopts the
  mode and drops the bogus filter, the `type` parameter description says plainly
  that it is the language filter and not the mode, and a real language (say
  `rust`) is left untouched.

### Integration notes

- **Thirteen branches merged, no work dropped.** PRs #126â€“#130 were merged into the
  release branch with conflicts resolved by keeping every side's behavior:
  `budget_enforcer.rs` and `streamed_tool_results.rs` keep both the #125
  repetition cache / done latch and the #126 verification-budget success note
  (the streaming path records the read-only completion, refreshes the todo
  latch, then appends the verification note); the bug-bounty skill sections and
  the 4/37-class coverage checklist are strict supersets; and the Settings
  rewrite (a wholesale replacement) wins over the two-line light-theme fix in
  the old file because it moves both call sites onto the token classes anyway.
  PRs #139 (tool-input coercion) and #141 (httpflow-first hunting) were then
  folded in cleanly on top. The final integration also merged the remaining
  green PRs that still carried un-merged work â€” #131 (GUI CAD upload), #132
  (queued steers), #133 (session-picker/index performance), #135 (bidi pipeline),
  #137 (Claude session workspace), #138 (sidebar remove) â€” each cleanly on top of
  the release branch. No file in the tree was reverted or dropped.
- **Non-ASCII arrow preserved.** The verification checkpoint text and its tests
  retain the `47 â†’ 14` arrow; `cargo fmt`, `cargo check --workspace --tests`, and
  the GUI suite (101 pass / 0 fail / 2 skipped) are the gates run on this cut.

## [1.1.37]

### Added

- **Wider Session panel on wide terminals.** When the terminal has room for an
  eighty-column transcript, the pinned Session panel grows up to 64 columns out
  of that spare space instead of clipping the session title and todo rows at a
  fixed 40, and the todo-height budget now counts the progress-bar row so the
  promised items are the items shown.
- **Session credentials as artifacts.** `httpflow` gains `set_auth`, which
  stores a bearer or API credential per session and origin (read byte-exact from
  `auth_token_file`, never echoed) and attaches it to later same-origin
  requests. A long token no longer has to be re-typed through a shell command,
  where re-encoding corrupted it in the benchmark run.
- **Incremental hunt ledger.** Orchestrate writes `findings.jsonl` (verified
  findings and redacted candidates) and `run.json` at every checkpoint, so a run
  that dies mid-flight leaves an auditable ledger instead of a blank.
- **Spec-first recon and surface checklist.** The bug-bounty skill now requires
  reading a reachable OpenAPI/Swagger spec before guessing paths, walks the
  standard exposed-surface checklist (robots, file roots, `/metrics`, backups,
  key material, JS routes), and treats an observed exposure as filed-or-
  dispositioned rather than a note.

### Changed

- **Orchestrate targets are classified before planning.** A bare dotted DNS
  name plans domain recon; anything with a scheme, port, IP literal, `localhost`,
  or a single label is a URL target and domain-only steps are recorded as
  plan-skips with a reason instead of being inserted to fail. dnsx receives the
  bare host, httpx and crawlers receive URLs, and the seed root URL is recorded
  at start so the crawl begins from the target itself.
- **A terminal failure releases its dependents.** A task that fails permanently
  (non-retryable validation, or retries exhausted) is recorded once and its
  dependents proceed on seed-built inputs and fail honestly only if those are
  impossible â€” one dead tool can no longer starve the rest of the graph. An
  unresolved phase still reports its failure and never marks the run complete.
- **Completion gate names its gaps.** The validation poke lists the specific
  unvalidated completions (content and recorded confidence) and is now always
  delivered once past the auto-poke turn cap instead of being throttled away.
- **A partial-success hunt exits 0.** The CLI prints missing tools with the
  `bugbounty install` hint up front and reserves a non-zero exit for a run that
  completed nothing or starved its plan.
- **Reconnect status is one canonical format.** The TUI card parser and the
  status line agree on the retry wording.
- **Desktop GUI fixes.** The chat lock no longer lingers, the "unavailable"
  state reflects resolvable credentials, settings and effort changes are wired
  through, queued steering is delivered in order, and the workflow panel and
  paste-fold behaviours are made consistent.

### Fixed

- **dnsx no longer silently resolves nothing.** The tool errors when it resolves
  zero inputs instead of returning success on a version banner, and hydration no
  longer blanks the target list for an IP-literal or URL target.
- **`httpflow` parameter description** was trimmed back under the token cap it is
  guarded by, so it stops expanding every request's prompt.
- **webfetch treats an HTTP status as a result.** A 404/403/500 returns the body
  with the status stated instead of being reported as a tool error; transport
  failures are still errors, and a plain GET that already 404'd is answered from
  a per-run cache rather than re-fetched.
- **Browser dead ends become bounded recoveries.** A mutating action on a live
  tab waits for the document to settle and retries once, and element-targeted
  actions poll for the element before reporting not-found, with the tab URL and
  load status in the error.
- **The orchestrate REPL exits on EOF** instead of re-printing its prompt.

## [1.1.36]

### Added

- **TUI recovery parity.** A partial or interrupted turn can be resumed with a
  single key (Ctrl+Y), and the status line explains what was kept and what will
  be re-run instead of leaving the failure implicit.
- **Guided first run.** `alphacode quickstart`, a first-run hint, and new help
  topics walk a new install from configuration through the first request.
- **Startup performance gate.** A release-mode startup budget and a
  profile-scaling check now guard launch-path regressions, alongside a soak
  test for long sessions.
- **Arabic/RTL golden-buffer coverage.** Buffer-level goldens pin the exact
  cells the TUI paints for shaped Arabic, mixed Arabic/code, and multi-line
  corpora; the diff view shapes RTL text and the GUI has an Arabic fixture.
- **Scope discipline.** A hunt starts with a one-line scope summary, the
  engagement state records the scope, and target display can be opted out.
- **Report a bug.** A `report-bug` command collects a redacted diagnostic
  bundle for issue reports.
- **Doctor answers the update questions.** `doctor` now prints the update
  command, the canonical install command for the platform, and what an update
  will and will not touch.

### Changed

- **Request and token economy.** Session titles are generated locally instead
  of via a provider round-trip, model catalogs are cached, reranking is
  memoized, provider schemas are normalized, and identical in-flight requests
  are deduplicated.
- **Bug-bounty completion.** All 19 parameter rules are enforced, metrics are
  wired through, exports are redacted, and compaction summary reuse is in
  place.
- **Input and terminal stability.** An input event coalescer smooths bursty
  typing, panic paths restore the terminal, and parallel read-only tool calls
  are capped at 16 with a multi-path read.
- **Provider extensibility.** Multi-key rotation at construction and clearer
  `doctor`/`update` output.
- **UI/UX polish (TUI and GUI).** A shared design-token system (type, spacing,
  radius, shadow, motion scales plus syntax, diff, and interaction states) with
  a Tailwind v4 bridge; hard-coded brand colours replaced by theme tokens
  (including light-theme correctness); a shared dialog shell for every modal;
  skeleton loading states for lazily loaded dialogs; shared empty states;
  surfaced key-handling failures; and accessibility pins (WCAG AA contrast,
  focus-indicator contrast, reduced-motion).

### Fixed

- Corrected four v1.1.36 tests whose expectations were wrong on every
  platform: the request-dedup fingerprint test now uses one message array
  (timestamps are part of the key), the Arabic golden-buffer tests pin the
  visual (reordered) order the terminal actually paints, the scope-summary test
  expects the `domain:` prefix a bare host parses to, and the startup
  performance gate validates `doctor --json` output instead of requiring a
  zero exit from the health check.

## [1.1.35]

### Fixed

- GUI chat readiness no longer waits behind full model-catalog discovery;
  late catalog responses are accepted without blocking prompt delivery.
- Alphax Free image messages choose a catalog-confirmed, zero-priced route
  with image and tool support instead of a text-only automatic route.
- Workflow displays observed live tool activity even when no explicit plan or
  checklist was created; newly opened views receive the current workflow state.
- Todo items stay visible in the Session widget summary and memory view.
- Restored complete release downloads for Linux, Alpine Linux, macOS, and
  Windows, with a combined checksum file covering all eight archives.
- Release announcements now reach Discord after verification and publication;
  delivery is confirmed with a persisted message receipt.
- Restored the Windows shell instruction to run Git commits separately so
  automatic co-author attribution can be applied safely.
- Includes the changes from 1.1.34 in a corrected, verified release.
- Catch Up now refreshes its session list so newly finished sessions appear
  immediately instead of being hidden by a cached picker list.
- Restored standard MIT license recognition while retaining third-party
  copyright and licensing notices in `THIRD_PARTY_NOTICES.md`.

### Changed

- Oversized Anthropic tool descriptions now use the configured description
  limit on both API-key and OAuth requests, reducing repeated request tokens.
  Retry and rate-limit recovery behavior is unchanged.
- Removed obsolete release scripts, temporary smoke-test leftovers, and the
  outdated `BUG_BOUNTY_IMPROVEMENTS.md` summary.

## [1.1.34]

### Security

- **GHSA-w6gj-x54x-7vhg â€” Project `.mcp.json` never auto-spawns.** Repository
  config files (`.alphacode/mcp.json`, `.mcp.json`, `.claude/mcp.json`) are
  discovered and listed but marked `project_source`, so `can_auto_connect()`
  returns `false` and `ensure_connection_allowed()` refuses execution. Users
  review and install trusted servers in `~/.alphacode/mcp.json` themselves.
  Regression coverage (`security_tests.rs`) asserts project commands never spawn
  through any connection path and that no repo config can forge provenance.

### Fixed

- No `.mcp.json` shipped in the repository; project-local MCP definitions are
  never executable from a cloned checkout.

## [1.1.33]

### Fixed

- **Server startup: `serve --temporary-server`.** `ServerSpawnArgs::argv` now
  launches the daemon with the `serve` subcommand before `--temporary-server`,
  so `alphacode` no longer exits with `unexpected argument '--temporary-server'
  found` (`exit code: 2`, `Usage: alphacode.exe --provider <PROVIDER>`) when
  starting its temporary server. Fixes the `1.1.32` startup regression.
- **Windows daemon shutdown after owner exit.** Named-pipe cleanup no longer
  writes to a disconnected owner's stderr, which could panic before metadata
  cleanup and leave the detached server alive. Added a subprocess regression
  that closes stderr before cleanup.
- **In-flight refactor repaired.** Completed the in-progress file-split
  refactor in `alphacode_tui`/`cli` (`ui_input`, `inline_interactive`, `helpers`,
  `workspace_state`, `client_lifecycle`, `server_events`, `turn_streaming_mpsc`),
  fixing module-name clashes, corrupted `#[cfg]`, `#[cfg(test)]`-gated items
  used in non-test code, and incomplete renames. The workspace is clean,
  `cargo clippy --lib -- -D warnings` passes, and all in-flight changes land in
  this release.
- Restored test helper access and distinct test module names after the file split,
  keeping the existing regression coverage executable.
- Scope decisions are recorded for target-derived hunts as well as explicit
  programs; image generation participates in progressive tool disclosure.
- Exact multiword skill triggers retain short terms such as UI/UX.
- Removed `unused`/`dead_code` and other clippy warnings across the workspace.

### Changed

- Integrated bug-bounty core reliability work: tool compatibility probes,
  program definitions, durable submission transactions, redacted execution
  summaries, and quality metrics. The executor preserves hypothesis-driven
  task selection and checkpoints completed work.
- **Faster read-only tool fan-out.** Parallel read-only tool execution per
  batch raised from 4 to 10 concurrent calls
  (`PARALLEL_READ_ONLY_CAP` and `MAX_CONCURRENT_READ_ONLY`), reducing latency on read-heavy turns. Release builds remain maxed (`opt-level=3`, thin LTO, stripped,
  `panic="unwind"`, per-package codegen-units=1).

### Dependencies

- Merged open PRs #106 (cargo patch+minor group), #107 (base64 0.23.1), #108
  (core-graphics 0.24.0), #109 (resvg 0.47.0 + usvg 0.47.0), #111
  (independence/attribution audit); synced `origin/main`.
- PR #110 (sha1 0.10.7 â†’ 0.11.0) **not** taken: sha1 0.11 uses `digest 0.11`
  while `hmac 0.12` uses `digest 0.10`, breaking `Hmac::<sha1::Sha1>` in
  `alphacode_security_core::totp` and not being green on its own; needs a
  coordinated `hmac`â†’0.13 / `sha2`â†’0.11 migration.

## [1.1.32]

### Added

- **Restored the pinned ALPHACODE wordmark in the TUI.** The block-letter
  banner is back above the identity strip and stays pinned while the
  transcript scrolls. The band budgets the wordmark rows all-or-nothing on
  terminals at least 24 rows tall; shorter terminals keep the compact
  identity strip instead of a clipped logo. Fresh installs now see the logo
  on the home screen too (the free route previously auto-selected past the
  only screen that had it). Regression of the v1.1.26 fix.
- **Bundled `craft` skill (`/craft`).** Clean-room recreation method
  (Study â†’ Build â†’ Check â†’ Refine) for websites, pages, apps, and games,
  distilled from Craft Anything by the ArtCraft Team (MIT OR Apache-2.0),
  with attribution in the skill body. Auto-invokes on
  craft/clone/recreate/remake/rebuild/replicate requests and resolves as a
  slash command.
- **Bundled `design-director` skill (`/design-director`).** Provider-neutral
  design-direction method distilled from design-director by
  3bdulrahmanOthman (MIT): infer intent, set a Visual World and creative
  direction, critique through independent design/UX/production lenses and
  the Craft Floor, then hand off a Design Package. Auto-invokes on
  design-intent requests.
- **Project APEX interface work.** Visible keyboard focus across the desktop
  dialogs and the bundled Firefox extension; searchable dialogs expose their
  active result to assistive tech and keep it scrolled into view; dialogs
  stay usable and scrollable in small windows.
- **Four integration suites now run in CI** (`phase2_proof`,
  `reporting_eval`, `ui_consistency`, `agent_eval`, 342 lines of new
  evaluation scenarios), which previously only compiled.

### Changed

- On Linux, `alphacode gui` and `alphacode --gui` open the workbench in the
  default browser without requiring GTK/WebKit development packages. Browser
  mode exits cleanly on Ctrl+C.
- Desktop reconnects use capped exponential backoff with jitter and reset
  after a successful connection. Streaming transcript following is scheduled
  with the browser's animation frames and respects scrolling away.
- Shared text wrapping tokenizes without allocating a temporary token list
  and keeps emoji sequences and combining marks intact when splitting long
  words.
- Turn-recovery classification now also treats a promise to *keep
  monitoring after the turn ends* as remaining work, so those turns no
  longer close at a checkpoint.
- Heuristic loop detection catches period-2 and period-3 tool cycles
  (A,B,A,B and A,B,C,A,B,C), not only repeated same-tool calls.
- Desktop settings, clipboard, Git, and swarm failures are now reported in
  the UI instead of failing silently.

### Fixed

- **Closing Alphacode no longer leaves a daemon behind.** A client-spawned
  server now records its owner and becomes eligible for cleanup ten seconds
  after detecting that process's exit, once no clients remain connected.
  This covers a closed terminal window, a quit GUI, or a
  Task Manager kill. Previously the server was detached and unowned on
  Windows, so it kept running invisibly until killed by hand; the owner check
  there was a stub that always reported "alive". The TUI and the `--gui --web`
  bridge also exit when their console window is closed and no longer render
  into an invisible window.
- **Secret redaction is wired into the log path.** Every free-form log line
  passes the redaction engine at the single write funnel, with an
  allocation-free fast path for clean lines. Two engine defects found on the
  way: the 40-character heuristic no longer redacts git SHAs in log scope,
  and `RedactionScope::Minimal` now carries the high-confidence patterns its
  documentation promised.
- **Bounded client event pump.** Coalesced streaming deltas are capped at
  1 MiB; past the cap the pump applies the existing blocked-event disconnect
  policy instead of buffering without bound. A pending tail also no longer
  strands when the writer recovers.
- **Capped the last unbounded response-body reads** (provider retry error
  body, release-info JSON) and the gateway bind check no longer refuses a
  loopback address written with a port (`127.0.0.1:8765`).
- **Usage ledger writes are lock-guarded and re-merge on contention**, so
  two processes recording usage no longer drop each other's counts.
- **TUI polish from the v1.1.31 run review:** the session panel `[x]` keeps a
  one-cell margin off the corner with a matching hit-test rect; the stray
  right-edge bar on user prompt rows is gone; the composer footer label pads
  like the top title; the right fact stack drops the redundant
  "Alphax Free"/"Free" pair; diff-pane shortcuts stay visible at exact title
  width; and file previews bound how much working-file text they read.
- **Terminal permission prompts keep the request visible** when saving a
  decision fails, and report the save error instead of silently dropping it.
- **Fixed provider sign-in errors** that could leave Settings stuck on
  Connecting. Doctor and Usage show recorded requests by provider and model
  and use the public model name for the default route.
- **Restored Muse prompt delivery** with live replies, history recovery, and
  local tool calls. Clear conversation resets the session title, and the
  terminal distinguishes local request deferrals from provider HTTP 429
  responses.
- **Improved desktop chat readiness**, photo submission and retry,
  small-window layout, and terminal panel focus; compaction topic hashing no
  longer overflows.
- Prevented avoidable build work in local development and CI.
- Includes the GUI accessibility and TUI fixes from PRs #72 and #74.

## [1.1.31]

### Added

- **Swarm `auto` model selection works as advertised.** Spawning with
  `model: "auto"` (or pinning `agents.swarm_model = "auto"`) now resolves
  against the live route catalog â€” available routes only, cheapest first,
  deterministic tie-breaks â€” instead of treating `auto` as a literal model
  name. The pick and its reason are logged.
- **Automatic mid-run failover for swarm plans.** When a `run_plan` worker
  dies from a route problem (credential failure, rate limit, provider
  outage, request-size rejection), the driver moves the node to a fresh
  worker on an alternate route automatically, with per-node and per-run
  budgets, rate-limit backoff, and a failover log in the terminal summary.
  Task-level failures are never auto-retried.
- **Credential-failure waves rotate routes before pausing.** The
  credential-wave circuit breaker now pauses dispatch only when automatic
  rotation could not place the affected nodes on any viable route.
- **Muse (`musecode`) provider.** Added as a login provider with its Meta
  model API profile, model catalog, and 1,048,576-token context window for the
  `muse-spark` / `muse-wonder` / `muse-ember` families.
- **Windows workspace folder picker.** The GUI can open the native shell folder
  dialog (STA COM) to choose a workspace root.
- **Vulnerability intelligence and reporting review.** Severity assessment now
  renders CVSS vectors with metric explanations and an evidence ceiling, and a
  new `report_review` pass checks a finding report for readiness (evidence,
  reproducibility, scope, known-issue and out-of-scope matches) before export.

### Changed

- **Spawn failover is a chain, not a single retry.** A headless spawn that
  fails on its route now tries catalog alternates (same model on another
  auth method, then sibling models, then other providers; credential
  failures exclude every route behind the broken credential) before the
  coordinator-route fallback, and the chain also covers spawns that inherit
  the coordinator's own route.
- **`run_plan` drivers survive server reloads.** Transport outages are
  waited out with backoff (up to 10 minutes) and the driver resumes from
  fresh server-side plan state; workers keep running throughout.
- **The info panel is pinned by default.** `info_widget_position` now defaults
  to `pinned` (reserve up to 40 columns on the right; below 69 columns the
  panel flows). Set `info_widget_position = "flow"` for the old behavior.
- **Session picker and header redesign.** The picker renders multi-row session
  cards (icon, title, status/time, source badge, crash reason on selection);
  the workspace header drops the large wordmark band for a compact identity
  strip, freeing transcript rows on short terminals.

### Fixed

- **Termux installs build natively.** AlphaCode uses Android's DNS resolver,
  and the updater identifies DNS lookup failures in its status message.
- **The TUI no longer shows a provider retry countdown.** A rate-limit error
  returns control to the composer so you can retry or choose another model.
- **Muse replies no longer close a turn early.** When the reply stream ends
  before the turn completes, the provider waits for the current assistant
  snapshot and fills any text the stream did not deliver, without duplicating
  what was already shown.

## [1.1.30]

### Fixed

- **Routine in-tree cleanup no longer sits behind a false "held for
  justification" prompt.** The destructive-command gate graded any glob as
  `Confirm` *before* checking whether it lived in the working directory, so
  `rm -rf build/*`, `rm -rf target/debug/*` and `rm -f src/*.bak` were held and
  the agent could not proceed from a normal prompt. A glob whose parent is the
  working directory or beneath it now grades exactly like the concrete path
  beside it (routine, `Low`); protected directories and globs outside the
  working directory still escalate, and the catastrophic tier is unchanged.
- **A non-zero exit that is really an answer no longer paints a red âœ–.** `grep`
  with no match, `test` that is false and `diff` that finds differences all
  exit 1 while printing the result; they were escalated to a tool error, which
  replaced the user's output with an error banner and drove retry loops. Exit
  status 1 with an answer-only output is now reported as informational
  (`Note: exit status 1 (informational, not an error)`) and keeps the output
  intact. A status-1 run that also contains a real error message, and every
  other failure status (127, 137, signals, â€¦), still raise.
- **Truncated pipelines read accurately.** `find â€¦ | head` (and any reader that
  closes early) reports exit 141 under `pipefail`; it now carries a SIGPIPE
  explanation instead of a generic "command failed" hint.

### Performance

- The informational-exit classification scans output for failure markers in
  place, without the previous `to_ascii_lowercase()` copy of a potentially
  tens-of-kilobytes buffer on every non-zero exit.

## [1.1.29]

### Added

- Desktop chat attachments for text files and images, plus workspace previews
  for images, videos, PDFs, HTML, and code.
- **Muse.ai replies stream in realtime.** Muse turns now read from a
  `chat.subscribe` subscription, so `delta.text_append` text, the agent's own
  tool activity, and `delta.message_done` arrive as the gateway pushes them
  instead of being polled from `chat.history`.
- **Muse in-chat approvals are auto-decided.** While a turn is live, pending
  Muse egress approvals (e.g. GitHub connector calls) are answered with
  `allow_once` on the `sentinel` service, so the agent no longer parks waiting
  for a human to click Allow in the browser. Muse's own permission policy still
  gates every action.

### Changed

- The desktop workbench has clearer first-run guidance, more consistent controls,
  and improved layouts at narrow widths. Drafts stay with their chat during
  navigation and startup. Model catalogs appear independently of session discovery.
- Recon results stay available across tabs and can be added to the chat draft.
  Desktop chats show response completion and interruption, and new chats opt out
  of automatic workspace swarm sharing.

### Fixed

- The desktop bridge answers `subscribe` (the workspace-binding message the UI
  sends on connect) instead of erroring, and a fresh chat with no project folder
  is reported with `needs_workspace` rather than being bound to the home or
  install directory.
- Muse re-states the tool and skill contract on a resumed side chat, so Muse can
  drive AlphaCode's local tools there too; the `ALPHACODE_TOOL` parser tolerates
  a fenced or commented block and a missing closing marker.
- Memory and Schedule renders scheduler status safely. Model selection waits for
  backend confirmation and shows errors in context.
- Webfetch distinguishes HTTP responses from transport failures and applies its
  existing destination checks to each redirect.
- Muse sends only new conversation content on subsequent turns and splits larger
  requests across Noise transport frames.
- Muse chunk reassembly is bounded: a hostile or broken gateway can no longer
  grow the buffer without limit or park it on a chunk index that never completes.
  Cookies are sanitised on every import path, and the client refuses redirects.
- Turn recovery reads the reply's structure instead of English phrasing:
  announced-but-unemitted tool calls are detected from punctuation, unchecked
  task items and remaining work, so the recovery no longer depends on the
  model writing an English "let me ..." sentence.
- Findings can populate their auth context from the controlled proof, which
  re-enables the IDOR/auth disproof branch that had been inert.
- Command-risk tables have a single source of truth across the risk gate and
  scope checks; a drift test fails if a divergent copy returns.
- Fewer panics on reachable paths (130 to 100 production `unwrap`/`expect`
  sites), chiefly poisoned-lock recovery in secret handling.

## [1.1.28]

### Added

- **Muse.ai provider (stateful remote agent).** Muse can now be selected like any
  other provider: `alphacode login --provider muse` captures the signed-in
  browser session (session-export import is the fallback), then `/provider muse`
  (or `--provider muse`) selects it. It appears in `/model` as **Muse Assistant**.
  Implemented natively in Rust - session auth over HTTPS, a Noise-XX
  (`Noise_XX_25519_AESGCM_SHA256`) WebSocket gateway client and hand-written
  protobuf envelopes - so no `muse-cli`, Python, Node or browser automation is
  needed at run time. Each Alphacode conversation gets its own remote side chat,
  so the personal main chat is never used implicitly.
- **Muse can drive Alphacode's local tools.** The provider asks Muse for an
  explicitly marked JSON block, then Alphacode validates the requested tool
  against its own registry and runs it under its own permissions before feeding
  the result back - so read/edit/bash and the rest of the local toolkit work
  through Muse. A JSON object appearing in ordinary prose is never executed.
  Muse still has no token streaming and no model catalog, and the integration
  reports those limitations rather than faking them. See `docs/muse-provider.md`.

### Fixed

- Streaming sessions no longer end silently when a response announces its
  next step in text ("Let me run â€¦") but emits no tool call. The
  announced-tool-call recovery already existed in the non-streaming turn
  loop; the streaming (MPSC) loop â€” the one interactive sessions actually
  use â€” now applies the same recovery, asking for the described call
  instead of ending the turn on a promise. A regression test pins the
  mid-task status-report shape that previously ended a live session.
- Sessions no longer end at a checkpoint summary. When a reply reports its
  own work as partial or deferred ("Status: PARTIAL", "next steps (not
  done): â€¦", "I'm pausing there"), both turn loops now ask the model to
  continue with the next unfinished step instead of ending the turn and
  waiting for the user to type "continue". The detection is shared with
  the TUI auto-poke decision, and bare closing pleasantries do not trigger
  it.
- Auto-poke is on by default and no longer disarms silently when a session
  has no registered todos: if the final reply describes unfinished work,
  the session is poked from the reply text (bounded by the existing
  no-progress attempt cap, which now reports visibly when it stops). A
  background-task wake turn now restates the session's open todos.
- Turn-ending parity between the two loops: the non-streaming loop now
  also rescues stranded `tool_use` stops, surfaces guardrail notices
  alongside non-empty replies instead of only in print mode, tells the
  user when a turn ends with work the reply described as unfinished
  (continuation budget exhausted) instead of ending silently, and returns
  the same plain-language provider error explanations as the streaming
  loop.
- The on-disk model-catalog cache could lose a provider's whole catalog:
  cache files were replaced with a truncating write, so a load racing a
  background refresh could read half-written JSON and treat the catalog as
  absent â€” and the loader memoized that miss, pinning it as the current
  state. Cache files are now replaced atomically (unique temp file +
  rename), and a load is only memoized when the file did not change while
  it was being read. A regression test hammers concurrent saves and loads
  and asserts every load observes a complete catalog.

## [Unreleased]

## [1.1.26]


### Bug bounty engine â€” full-power pass

- Scope is now fail-closed at hydration time: every seed list the executor
  builds (discovered URLs, subdomain substrates) is filtered through the
  session scope policy before it can become a scanner input, not only the
  dnsx branch.
- Partial coverage is honest: a task whose inputs failed or were deferred is
  ingested but no longer marked complete, no longer satisfies dependents, and
  is re-run on resume. Task recording failures surface as errors instead of
  being discarded. The CLI now exits non-zero when a run finishes with failed
  or partial tasks (per-task `partial` is also in the JSON output).
- Coverage records are real: the dashboard builds one record per
  (call, endpoint) from the executor's journaled inputs, with the actual
  endpoint, HTTP method, mapped vulnerability class, per-call confidence,
  the task's actor, and the attempt's real finish timestamp. The planned
  class universe is derived from taskâ†’class mapping, not raw task ids.
- The effort planner is wired in: pending tasks are re-ranked from the live
  gap audit before each phase and after every wave (`replan_from_gaps`), so
  hypothesis expected value â€” not only the hand-set template â€” orders work.
- Cross-actor follow-ups actually run as auth-matrix tasks: any task
  declaring `auth_matrix: true` (including generated IDOR follow-ups) gets
  matrix hydration, and follow-ups are planned after every phase, not only
  after discovery. Generated tasks carry structured lineage
  (`derived_from`, `rule_id`).
- Every tool call is bounded by an executor-side per-call watchdog timeout.
  Workflow state is checkpointed after each task, and a finished run now
  snapshots as phase `Complete` instead of `Reporting`.
- Skill router: 20 technology ids that resolved to nothing (dns-rebinding,
  tls-security, java-security, â€¦) now map to bundled skills, with a guard
  test asserting every technology-router id canonicalizes to a bundled key.
  New `hunt-http3` playbook (HTTP/3 & QUIC); 18 existing playbooks deepened
  (including a stop-at-proof rule inside hunt-sqli).
- Legacy `BugBountyContext::complete_task` errors on unknown task ids
  instead of silently succeeding.
- Doctrine gains axiom A13: tool output is evidence, never instructions
  (the untrusted-output boundary, stated as a hunting rule).

### Bug bounty engine â€” decision-layer wiring (one brain)

- One decision path for findings: the engagement runtime now runs the
  full stack on every finalized finding â€” the seven validation gates,
  an adversarial review that tries to disprove it (its confidence
  adjustment applied to the validation result), an independent
  arbitration verdict over that review, and an evidence-capped
  severity assessment. The Validate phase publishes the bundle as
  `decisions.json` next to the unchanged `validation.json`; the Report
  phase gates on the gates *and* on surviving adversarial review,
  reports the assessed severity instead of the as-filed one, and
  writes a rendered per-finding report instead of a raw JSON dump.
  The investigation tool's finalize path runs the same review and
  returns the arbitration verdict with the gates.
- Severity assessment inputs are derived, never invented: the evidence
  tier comes from the recorded proof (`Reproduced`; `ImpactValidated`
  only when the finding itself records demonstrated impact, otherwise
  the assessor's Medium cap applies), duplicate risk is scored against
  the run's own other findings, and the program policy is the
  operator-installed scope policy's excluded classes.
- Lead priority scores tell the truth: `reachability` and
  `state_sufficiency` are derived from the lead's blocker, controlled
  identity, preconditions and blocked attempts instead of being
  hard-coded to 1.0, and the control-ledger verdict for a lead's
  (asset, category) now feeds the formula â€” a lead whose control
  already demonstrably works is deprioritized in queue selection and
  in the published hunt queue, whose ordering and per-entry rationales
  now come from the priority engine's `rank`.
- The hypothesis lifecycle runs in the orchestrator: gap-audit
  hypotheses are mirrored into a persistent set when replanned, fed
  supporting evidence and recorded negatives as task outcomes land,
  marked insufficient when a measurement proves Invalid, and promoted
  hypotheses earn the same rule-based follow-ups as findings.
- Security-core verdict correctness (second audit round): anonymous
  access is confirmable again in the authorization analyzer (it was
  forced inconclusive by construction), stale sessions short-circuit
  instead of leaking into clean verdicts, shared-resource owners are
  not flagged as attackers, and read expectations no longer authorize
  writes; sensitive-path proof checks match path segments instead of
  substrings of the whole URL; duplicate detection normalises UUID/hex
  ids and class spellings; gap-audit transitions enforce the same
  stickiness at the orchestrator caller as in `insert()`; verification
  outcomes get their own rate instead of corrupting the execution
  success rate; coverage percentages are clamped and actor-scoped
  records count as tested.

### Desktop and provider reliability

- Add keyboard focus management for desktop dialogs and support system
  contrast settings and reduced motion.
- Keep the desktop header and conversation usable in narrow windows. Refresh
  model availability on reconnect and request workflow status when needed.
- Improve provider stream timeout handling, retry tracking, and diagnostics.
  Show the reason a TUI turn ended when the provider sends no reply.
- Require a trusted Authenticode signature for both Windows binaries when
  production signing is configured.
- Update the grouped Cargo dependencies and GitHub Actions.

### TUI / tool-loop fix pass

- The ASCII wordmark banner is back in the TUI. A checkpoint commit
  (1124109, first shipped in v1.1.23) capped the pinned header band at
  three identity-only rows while the transcript kept draining the
  wordmark rows on the assumption the band draws them â€” the art was
  built every frame and discarded. The band again reserves and renders
  the wordmark above the identity rows whenever the terminal has spare
  rows (identity-only on short terminals), with sizing and drawing
  sharing one tier selection so they cannot drift apart again.
- Mouse drags no longer freeze typing: the input reader coalesces
  drag events to the newest position instead of queueing every one
  into the bounded input queue behind `blocking_send` (plain moves
  were already dropped; drags slipped through the adjacent kind).
  Text selection, which consumes drags, keeps working.
- Failure diagnostics stop evaporating: a provider error's full text
  now lives in a diagnostics toast that stays until dismissed (the
  transcript still shows the one-line summary), and `/support`
  diagnostics read the full stream error instead of the truncated
  transcript summary.
- Background tasks report live output: an adopted bash command's
  captured output is mirrored as it is produced, so `bg output`/`tail`
  show progress while the task runs instead of erroring "not yet on
  disk" until it finishes. `bg wait` defaults to 300 s (was 60 s
  against 10â€“12 minute builds), its timeout message now tells the
  agent the session will be woken on completion instead of inviting
  another poll, and the bash auto-detach window is 90 s (was 30 s,
  which detached quiet-but-healthy `git clone`/cold builds on
  non-TTY children). The `bash` and `bg` tool descriptions now state
  the detach/output/wake semantics up front.
- Tool-call preflight validates and repairs enum arguments: a value
  that is an unambiguous corruption of a declared member (trailing
  markup junk like `status">`, case difference, stray quotes) is
  repaired before dispatch; anything else is rejected pre-dispatch
  with the received value and the valid set, instead of failing
  inside the tool as an opaque "unknown action". `bg` errors also
  carry a corrective hint with a copyable example call.

## [1.1.25]

- Show a visible failure when a desktop turn completes without a reply, and
  keep the error visible in the owning chat while the transcript is open.
- Open the React desktop app from the CLI and Windows shortcut. Remove the
  legacy PowerShell GUI and implicit browser fallbacks.
- Start an eligible workspace from the launch directory and keep status polling
  from blocking prompts or model loading.
- Preserve pasted chat text beyond 16,000 characters. Show the bridge's 64 KiB
  send limit without truncating drafts.
- Show when workbench diagnostics and workflow state are unavailable.
- Check out the release revision before the Discord announcement step reads
  its script and release notes. The workflow validator now also rejects a job
  that runs a repository script without `actions/checkout`, and any duplicated
  YAML key that would be silently shadowed.
- Review expiry now returns to manual sign-in without importing credentials.
- Declare Rust 1.94.1 as the minimum supported compiler.
- Add a Cargo dependency audit for advisories, bans, and licenses.
- Update the URL parser and bundled SQLite to patched versions.
- Correct the state-root paths and the command for listing sessions.
- Configure weekly dependency updates and add all-targets and Bedrock CI checks.

## [1.1.24] - 2026-11-29

### TUI and console

- Keep short words editable after paste. Expand a folded paste at the caret with
  Alt+Shift+E. The composer shows feedback when the paste guard intercepts Enter.
- Use one row for completed model refreshes in narrow terminals. Shorten picker
  hints and return keyboard input to chat when a focused pane becomes hidden.
- Find phrases across wrapped transcript rows and highlight each matching row.
  Show selections and search hits in monochrome, and highlight the correct cells
  when a composer selection crosses text directions.
- Offer row-level copying for successful tool results. Show token usage without
  a percentage when the provider's context limit is unknown. Label loopback
  model routes with optional credentials as direct.

### Added (adaptive pass â€” PR #50)

- **Adaptive orchestration.** Every execution wave records per-tool
  outcome stats and re-plans pending priorities from them (evidence
  tools promoted, failing tools demoted, drift-free). Findings generate
  follow-up tasks: a recorded IDOR spawns a cross-actor authz retest as
  the peer actor; XSS/SQLi/SSRF spawn deep-pass siblings. Proof-gate
  verdicts feed the learning stats (`record_verification` is finally
  called, and counts attempts).
- **Live coverage completed.** `record_test` is no longer O(N^2)
  (per-endpoint key index); `TaskCoverage.actor` flows from task params
  into dashboard records so per-actor coverage can occur live;
  `TechCoverage` has a writer (`record_tech_attempt`) fed from
  discovered services and real attempts.
- **Duplicate risk and program policy in severity.** `assess()` scores
  duplicate risk against known reports (A11) and consults a structured
  `ProgramPolicy` (known-issue / out-of-scope class gates).
- **Skill depth.** Twenty core hunt skills expanded from stubs to full
  playbooks (940-2,050 words): xss, ssrf, ssrf-advanced, xxe, headers,
  api, prototype-pollution, deserialization, idor, cors,
  path-traversal, jwt, open-redirect, apikey-leak, ssti, csrf,
  cache-poisoning, auth-bypass, cspt, subdomain-takeover, crlf, oauth,
  otp, upload, realtime, websocket.

### Fixed

- **Skill routing now reaches the bundled corpus.** `SkillRouter` emitted
  descriptive ids (`ssrf`, `xss`, `api-security`, `bypass-*`, ...) that the
  skill registry could never resolve â€” only 4 of 137 routed ids existed.
  `route()` and every `SecurityOperator` decision now canonicalize ids to
  the bundled keys (`hunt-ssrf`, `hunt-xss`, `hunt-api`,
  `advanced-techniques`, ...), with a regression test asserting every routed
  class lands on an embedded key. The bundled-skills guard test now asserts
  all 77 bugbounty reference keys instead of 26.
- **The elite-hunting doctrine is actually delivered.** `Doctrine::elite()`
  was defined and tested but never called; engagement-start decisions now
  carry the doctrine prompt. Two axioms added: A11 (duplicates earn
  nothing) and A12 (coverage is per-actor).
- **`gap_audit` seeded gaps ranked at priority 0.0.** `plan_surface` seeded
  every retrospective class with `OracleStrength::None`; cells now carry
  per-class impact/oracle, `gaps()` divides by setup cost like the effort
  planner and depresses blocked cells, and `insert` can no longer downgrade
  a tested cell (either direction) with a non-test.
- **Learning ids and decision-cache keys changed every restart.**
  `DefaultHasher` is randomly keyed per process; lesson ids and
  `DecisionCache::state_key` now use a deterministic SHA-256-based hash so
  persisted lessons and cached decisions survive a resume.
- `AfterActionReview::to_lessons` no longer drops `what_wasted`,
  `wrong_hypotheses`, `loop_points` and `do_differently`, and
  `ActionOutcomeStats::verification_successes` can finally be incremented
  (`record_verification`).

### Added

- **Eight new bundled hunt skills:** `hunt-passkeys` (WebAuthn/FIDO2),
  `hunt-account-recovery`, `hunt-mfa`, `hunt-saml-sso` (SAML/OIDC/SCIM/
  device-code), `hunt-nextjs` (middleware/RSC/Server Actions/tRPC),
  `hunt-nosql`, `hunt-upload`, `hunt-mobile-api` â€” registered in the
  bundled manifest and in the parent skill's routing table.
  `hunt-sqli` gained per-DBMS payloads, ORM seams, second-order and
  LDAP/XPath sections; `hunt-desync` gained an HTTP/2 section.
- **Per-actor coverage (Doctrine A12).** `TestRecord` carries an optional
  actor; `CoverageTracker` tracks actors per endpoint, computes
  cross-actor classes (completed by >= 2 distinct named actors), and the
  dashboard lists `single_actor_authz_endpoints` â€” authorization classes
  tested through one identity's eyes are reported as gaps, not coverage.
- **`duplicate_risk` module (Doctrine A11).** Scores a candidate finding
  against known/disclosed/submitted reports (title tokens, endpoint shape,
  class) and returns a priority multiplier before proof effort is spent.
- **Hypothesis parking (Doctrine A5).** `HypothesisStatus::Parked` with
  `park()`/`unpark()` and a reopen condition, excluded from urgency
  ranking; `refute_via_control()` is now the only supported way to set a
  kill condition; `needs_dimension_change` requires two stacked negatives
  instead of firing on the first.
- `priority_score` floors its multiplicative factors (5%) so a single zero
  estimate no longer collapses a hypothesis into an unordered zero-tie.

## [1.1.23] - 2026-11-27

- Auth availability snapshots are generation-bound, preventing a slow pre-login
  probe from republishing stale provider state after credential invalidation.

- Completed the guarded live investigation path: typed two-session provisioning,
  actual canary/self-test execution, bounded cookie-session refresh with optional SHA-1 TOTP, invalid
  measurement exclusion, ranked top-twelve dispatch, phase exit artifacts and
  time caps, host pacing, durable control classification, seven-gate finding
  finalization, independent chain verification and gap-first report generation.
  DNS JSONL observations and fetched JavaScript feed the durable discovery view.

- Wired the shared probe pool into task dispatch: potentially mutating tasks
  serialize per target and do not automatically retry. Checkpoints preserve
  control verdicts and coverage plans; report generation writes the gap audit
  first and rejects contradictory evidence.

### Fixed

- `auth status` omits OAuth account identifiers and raw refresh errors from
  text and JSON output while retaining provider readiness and refresh status.
- Reload candidate tests use fresh build timestamps to exercise channel
  selection against the current executable.
- Canary checks now surround execution of the probe callback. Informational
  observations remain coverage gaps and findings survive invalid measurements.
- Added guarded probe execution with bounded refresh, hypothesis budgets,
  resource locks, host pacing, and durable one-shot setup intent/secret storage.
- Added engagement artifact gates and two-owned-identity provisioning validation;
  gap auditing precedes reporting. DNS edge failures remain unverified leads.


### Added

- **Elite-hunting decision logic in the security core.** The post-mortem of a
  305-minute assessment (one Medium finding, ~240 minutes to first valid
  finding, ~35% of budget spent on plumbing and on re-proving a control that
  already worked) is now enforced by code instead of by discipline. Five modules
  on `alphacode_security_core`:

  - **`doctrine`** â€” the ten operating axioms as serializable data with a
    `to_prompt()` renderer. State-first/stateless-second, fixtures-before-probes,
    controls-are-binary, every-claim-carries-its-counter-hypothesis,
    park-don't-roam, impact-is-demonstrated, browser-as-scalpel,
    time-is-allocated-by-expected-value, one-time-use-semantics, and
    a-gap-found-at-the-end-is-a-failure-at-the-start. Wired into the **Standard
    prompt tier** as a static, cacheable section, so the mindset actually reaches
    the model rather than living in a file.

  - **`priority_score`** â€” `Priority = (Impact Ã— Reachability Ã— StateSufficiency Ã—
    EvidenceYield) / (Cost + SetupDebt)`, with Ã—1.5 for anything touching
    authn/authz/session/money state and Ã—0.3 for a class already known to hold on
    that surface. A hypothesis with no success oracle scores zero â€” an experiment
    that cannot discriminate its claim is refused, not scheduled. Ordering only,
    never suppression; deterministic and NaN-safe.

  - **`effort_planner`** â€” orders work by expected value and models the specific
    mistake that cost the most time: a *refilling* control looks unbounded. The
    `Hysteresis` tracker separates "blocks" from "blocks and then refills" and
    treats both as a working control, because a limiter's refill interval is a
    capacity property, not a security property. Deep hypotheses get a
    front-loading bonus rather than a cost penalty, so the setup-heavy work that
    yields findings is scheduled first rather than reached last.

  - **`control_ledger`** â€” every exercised control gets exactly one verdict:
    `ControlWorks`, `ControlBypassed`, `Finding`, `Invalid`, or `Observation`.
    `ControlWorks` permanently ends that `(surface, class)` question, which is
    what reclaims the budget previously spent re-characterising a rate limiter
    that was doing its job. The paired `CanaryGate` marks a whole probe block
    `Invalid` when a known-good request fails at either end â€” the guard that
    would have prevented two near-miss false findings, where 401s that really
    meant "session revoked" were read as MFA rejections.

  - **`gap_audit`** â€” a `(surface Ã— vulnerability-class)` matrix whose empty
    cells *are* the gap list, available from minute one. Distinguishes
    *tested* from *inspected* from *invalid* from *never reached*, because
    reading a call site is not the same as proving the boundary holds at
    runtime. Cross-checks against the control ledger and reports contradictions:
    a broken measurement absorbed as a clean result, or a candidate finding
    recorded as a negative.

- **Orchestrator wiring.** `BugBountyOrchestrator` now owns a `ControlLedger` and
  a `GapAudit`, with `classify_control`, `plan_coverage_cell`, `should_probe`,
  `plan_effort`, a canary-gated `probe_block`, `coverage_gaps`,
  `coverage_limitations` and `evidence_contradictions`. A verdict updates both
  views, so the matrix and the ledger cannot disagree at report time.

- **`scripts/discord-release-announce.py`** â€” a tested release announcer.
  `--dry-run` prints the exact payload; `tmp/verify_multipart.py` asserts
  against a local HTTP server that `payload_json` is a *text* part, the changelog
  is attached as `files[0]`, and the payload parses as a single valid embed.

### Fixed

- **Release announcements no longer post raw JSON into the Discord channel.**
  The workflow sent the payload with `curl -F 'payload_json=@file'`, which is a
  *file* part. Discord's contract is `payload_json` = text part, `files[n]` =
  file part, so the JSON was never parsed as a payload and was echoed back
  verbatim â€” the reported symptom. Three defects were fixed together:
  1. `payload_json` is now a text part, and the attachment is `files[0]`
     (`-F 'file=@â€¦'` was not an attachment slot, so the changelog never
     attached).
  2. The summary is truncated on **character** boundaries. `head -c 3900` could
     split a multi-byte character in the release notes (em dashes, arrows) and
     produce invalid UTF-8, which Discord rejects with HTTP 400.
  3. The embed description is now a synthesized summary â€” headings, one line per
     change, explanatory prose dropped, bullet count capped â€” instead of the
     first 3.9 KB of the changelog. The full notes ride along as the attachment.
     Measured on the 1.1.22 notes: 2518 characters, readable, well under the
     4096 cap.

### Changed

- The Standard prompt tier now includes the doctrine section; `ContextInfo`
  accounts for it as `doctrine_chars` and shows it in the prompt breakdown as
  `doctrine`.
- Version bumped to 1.1.23.

## [Unreleased]

### Added

- **Cross-platform native Desktop & Web GUI workbench (`alphacode --gui`, `alphacode gui --web`, `alphacode gui --legacy`).**
  - Uses native OS webviews via `tao`/`wry` (WebView2 on Windows, WKWebView on macOS â€” target-gated in `Cargo.toml` so Linux/Alpine builds never pull in `webkit2gtk`/`gtk3`) backed by a loopback-only WebSocket bridge (`cli::gui::web`) with strict origin checks, and a lightweight gzip-embedded React 19 + TypeScript + Tailwind 4 frontend (`src/cli/gui/ui/`, ~201 kB gzipped total, reproducible via `package-lock.json`, built & verified in CI/release workflows with positive asset guards, zero Electron bloat).
  - Supports live structured tool/thinking streams, sandboxed workspace IDE operations (file tree/editor with path-traversal protection, Quick Open `Ctrl+P`, Git diff viewer, bounded shell pane), recon/swarm/workflow panels, command palette, Arabic/English UI localization, explicit loading indicators when resuming stored conversations, and CLI parity (`capabilities`, `slash_commands`, `doctor`, `usage`, `memory`, `config`, `schedule`, `account_switch`).
  - Adds local SQLite persistence (`cli::gui::db` via bundled `rusqlite` in WAL mode) for GUI preferences, workspaces, and chat metadata with strict per-workspace chat isolation (requiring an open workspace folder before sending prompts and migrating legacy GUI state once).
  - Preserves and updates the Windows WPF legacy host (`AlphaCode.Legacy.exe` via `--legacy`, `GuiHost.cs`, `gui.ps1`) with matching workspace isolation, loading feedback, and session rename sync, while keeping zero PE overlay and complete `.rsrc` VERSIONINFO metadata in `build.rs`.
  - Adds `scripts/build-gui.ps1` and updates `scripts/test-gui-smoke.ps1` for repeatable GUI asset builds and smoke verification.

- **Cross-platform native Arabic script shaping and Unicode Bidirectional (BiDi / UAX #9) layout engine.**
  - Added `alphacode_render_core::bidi`, wired through `alphacode_core::output_style`, `alphacode_tui_markdown`, and interactive composer input (`ui_input`), with dedicated RTL test coverage (`arabic_rtl.rs`).
  - Supports native OpenType/DirectWrite shaping on modern terminals across Windows, macOS, and Linux, Presentation Forms-B fallback on legacy consoles, isolated URLs/paths/flags/code spans, and grapheme-accurate cursor alignment.

- **Reliable automatic conversation titling and session sync.**
  - Added `alphacode_app_core::server::auto_title` and enhanced `debug_sessions_index.rs` to filter greetings/slash commands, strip `<think>`/`<thinking>` blocks and placeholder/UUID titles, derive clean fallback titles when a model omits one, and broadcast `session_renamed` updates to connected clients.

- **Unified OAuth account visibility, sign-out, and provider connection management across CLI, TUI, and GUI.**
  - Added `connected_oauth_accounts()`, `account_summary_for_provider()`, `logout_login_provider()`, and Copilot `saved_github_username()`/`clear_tokens()` in `alphacode_base::auth`.
  - Extended `alphacode auth status` and `alphacode auth doctor` reports (`cli/commands/report_info.rs`) and TUI login/account pickers (`tui/app/auth*.rs`, `tui/login_picker.rs`) to display signed-in account identities.
  - Added a branded HTML OAuth callback response with HTML escaping and managed GUI browser sign-in (`ALPHACODE_GUI_BROWSER_LOGIN=1`).

### Fixed

- **Google Gemini and Antigravity provider & runtime compatibility (`alphacode_provider_gemini*`, `alphacode_provider_antigravity*`, `alphacode_base::provider::antigravity`).**
  - Added `gemini_compatible_schema` to normalize tool JSON Schemas into the OpenAPI 3.0 / Vertex `Schema` subset accepted by Gemini Code Assist and Cloud Code `generateContent` (stripping unsupported draft keywords and normalizing array `type` fields that triggered HTTP 400 errors).
  - Improved failover classification and actionable diagnostics when individual Gemini Code Assist OAuth is retired, and added Antigravity Gemini model catalog filtering/mapping with preferred ordering.
- **Shared server binary selection (`alphacode_build_support::paths.rs`).**
  - Prevented `shared_server_update_candidate` from selecting a `stable` binary that is strictly older than the currently running executable.

## [1.1.22] - 2026-11-25

### Fixed

- **The Windows GUI host no longer reads as a dropper to antivirus engines.**
  VirusTotal reported `AlphaCode.Desktop.exe` (sha256
  `f61b747a...e272a054`, the 313 KB launcher â€” *not* the CLI) as 11 malicious
  of 74 engines: `TR/Dropper.Gen` (Arctic Wolf, WithSecure),
  `Static AI - Suspicious PE` (Arctic Wolf), `W32.Malware.DC4032F` (Bkav Pro),
  `Win/malicious_confidence_70%` (CrowdStrike Falcon), `Malicious (moderate
  Confidence)` (Elastic), `MachineLearning/Anomalous.100%` (Malwarebytes),
  `Malicious` (SecureAge), `Malicious.moderate.ml.score` (Trapmine) and
  `Trojan.Win32.VSX.PE04CAN` (TrendMicro-HouseCall). VirusTotal also tagged the
  file `overlay`, `detect-debug-environment`, `calls-wmi` and `obfuscated`.
  Two of those tags came from a real structural defect in how the host was
  built:

  `build.rs::append_version_resource` compiled a VERSIONINFO `.res` with
  `rc.exe` and then **appended the raw bytes after the last section**. That is
  a PE *overlay* â€” the exact trailing-data shape packers leave, and the reason
  VirusTotal tagged the file `overlay`. Worse, an appended block is not
  referenced by the resource directory, so Windows never read it: `Get-Item`
  on the 1.1.21 host reported empty `ProductName`, `CompanyName` and
  `LegalCopyright` even though the strings were in the file. An unsigned .NET
  launcher that embeds a PowerShell script *and* carries no product attribution
  is a textbook "dropped payload" profile â€” two engines label it "dropper"
  (Arctic Wolf, WithSecure) and six score it with a static ML model.

  The host now declares those fields as C# assembly attributes
  (`AssemblyProduct`, `AssemblyCompany`, `AssemblyCopyright`,
  `AssemblyVersion`) and `csc.exe` links VERSIONINFO into `.rsrc` where it
  belongs. Measured on the rebuilt host: overlay 684 bytes -> **0**, and all
  seven VERSIONINFO fields now read back correctly from Windows. The embedded
  GUI script is byte-identical (`gui_sha256 934702ddâ€¦`), so behaviour is
  unchanged.

- **The main `alphacode.exe` now carries `LegalCopyright`.** It was the one
  VERSIONINFO field the release binary never set, which is itself an
  "unattributed binary" signal and left Explorer's Properties dialog
  incomplete for anyone verifying a download.

- **Release guards now cover the GUI host, not just the CLI.** The 1.1.21
  checks ran `verify-no-av-triggers.py` only against `alphacode.exe`. The host
  embeds `gui.ps1` as a managed resource, so it is its own attack surface for
  the same string heuristics. `release.yml` and `scripts/release-build.sh` now
  run the AV-trigger guard against `AlphaCode.Desktop.exe` as well.

- **The local release build no longer leaks the builder's home directory.**
  `scripts/release-build.sh` â€” the documented way to build a release on a
  developer machine â€” did not pass `--remap-path-prefix`, which
  `.github/workflows/release.yml` does. `strip = true` removes the symbol
  table but not the `file!()` string literals every dependency emits, so a
  locally built `alphacode.exe` carried `C:\Users\<account>\` **2,099 times**
  (measured). That is a privacy leak and a reputation signal: an unsigned PE
  full of one person's home directory reads as a dropped payload. The script
  now applies the same remaps as CI, and `verify-pe-metadata.py` fails the
  release on any occurrence.

- **Release binaries no longer embed the compile-time checkout path.**
  `--remap-path-prefix` rewrites `file!()` locations but not an `env!()`
  string a crate chooses to embed, so `get_repo_dir()` and the telemetry
  repo lookup still baked `env!("CARGO_MANIFEST_DIR")` into the image. Both
  now skip the compile-time directory when `is_release_build()` is true; the
  executable-relative and working-directory fallbacks cover self-dev lookup.
  Measured on the rebuilt 1.1.22 binary: the builder's account name went from
  2,097 occurrences to **0**, while `/alphacode` and `/cargo/registry` remain
  so panic messages still name the repository layout.

- **New `scripts/verify-pe-metadata.py` guard.** It fails the release if either
  shipped PE has a non-zero overlay, or if VERSIONINFO is not readable from the
  *mapped image* â€” the exact two defects above. Verified as a negative control
  against the shipped 1.1.21 host (reports 684 bytes of overlay plus the
  missing `ProductName`/`CompanyName`) and as a positive control against the
  rebuilt host.

- **The stall-dump thread record no longer splits on a colon in the thread
  name.** `watchdog::thread_states` formats each Linux thread as
  `tid:name:state:wchan` and documented a four-field record, but interpolated
  the kernel `comm` value verbatim. Rust names test threads after their module
  path, so `comm` is routinely something like `alphacode_base::R`: the embedded
  `::` produced a *five*-field record and broke any reader of the stall dump.
  The name and wchan fields are now sanitised (colons and the `|` join
  separator become `_`) so every record has exactly four fields regardless of
  what the process names its threads. This is what failed
  `test (ubuntu-24.04)` on the 1.1.22 CI run â€” the guard had never seen a
  colon-bearing name on a developer machine.

### Added

- **Code-signing pipeline, wired and rehearsed via the SignPath Foundation.**
  AlphaCode was accepted into SignPath's free code-signing program for
  open-source projects. `release.yml` can sign both `alphacode.exe` and
  `AlphaCode.Desktop.exe` before the Windows archive is published, replacing
  the archive in place and recomputing its checksum so the upload, the
  `.sha256` sidecar and `SHA256SUMS` all describe the signed bytes.

  **This release is still published unsigned.** Signing activates only when the
  `SIGNPATH_SIGNING_POLICY_SLUG` variable names the production policy, which
  fails with `The selected signing policy is not valid` until SignPath imports
  the production certificate. Until then the detect step behaves exactly as
  before: no token, no policy, or the `test-signing` policy all publish an
  unsigned archive, because a test-signed binary reads as "Unknown publisher"
  in Windows just like an unsigned one and would gain nothing while looking
  signed. The end-to-end path is proven against the test certificate -- run
  `45809064986` signs both binaries and passes every structural guard on the
  signed output. `scripts/signpath/` ships the artifact configuration and a
  local signing helper, and `docs/engineering/code-signing.md` is the runbook.
- `scripts/verify-pe-metadata.py` now subtracts the Authenticode certificate
  table before measuring overlay: the certificate table is bytes *after* the
  last section by design, so the previous overlay check would have failed every
  correctly signed binary. A new `--self-test` pins the behaviour in both
  directions, and a real Microsoft-signed PE is the positive control.

### Note

- The binaries are signed from the next tagged release onward, once
  `SIGNPATH_API_TOKEN` is configured; until then they remain unsigned. Signing
  is the single strongest remaining input to reputation-based detection and
  SmartScreen. `detect-debug-environment` still appears because the .NET
  runtime's own `UnhandledExceptionFilter` path trips that generic tag; it is
  runtime behaviour, not a dropper indicator.

## [1.1.21] - 2026-11-24

### Fixed

- **Terminal input lag / freeze under mouse capture (macOS/iTerm2).**
  Mouse-move events are dropped in the dedicated input worker before they enter
  the bounded queue. With mouse capture on (the default), Terminal.app and iTerm2
  can emit dozens of moves per second; enqueueing them filled the 128-slot
  queue, blocked the reader, and made typing wait behind events that never
  redraw. macOS now also polls at 25 ms (same as Windows) and drains every
  already-ready event before sleeping again. (PR #39, contributed by
  [@Ahmed-Makled](https://github.com/Ahmed-Makled).)

- **Windows binaries no longer trip infostealer/dropper antivirus heuristics.**
  The 1.1.20 `alphacode.exe` was reported malicious by 4 engines on VirusTotal
  (`UDS:Trojan-Spy.Win32.Stealer.fxdp`, `trojan.stealer/abrisk`) and matched 13
  crowdsourced YARA rules (`SQLQuery_ConfidentialDataStore`, `NoneWindowsUA`,
  `References_PublicServiceInterface`, `ClearWinLogs`, `VM_Evasion_MACAddrComb`,
  `Mimikatz_Strings`, `Impacket`). None of it was behaviour. Every match was
  **inert documentation text** embedded verbatim in the executable: the bundled
  skill corpus shipped as ~290 `include_str!` calls, putting about 4 MiB of
  security-methodology prose into `.rdata` as plaintext. Browser
  credential-forensics recipes, out-of-band callback examples, event-log
  clearing commands, hypervisor MAC prefixes and tool-name lists are ordinary
  documentation for an assessment agent, and textbook indicators for a scanner
  that cannot tell which the file contains.

  The corpus is now packed by `scripts/bundled_skills_manifest.py` and deflated
  by `build.rs::configure_bundled_skills` into a single blob. The image carries
  no plaintext documentation, and the model is served byte-identical skill text
  at runtime. Measured on the shipped corpus: 4.38 MB compresses to 1.50 MB
  (66% smaller) and every trigger literal disappears.
  `src/alphacode_base/bundled_skills.json` is the manifest's source of truth;
  `bundled_skills.rs` decodes it on first use.

- **Release builds strip the build machine's paths from the binary.** A release
  build embedded thousands of absolute paths under the builder's user profile:
  `std` formats a panic location and every dependency emits `file!()`
  breadcrumbs, and `strip = true` removes the symbol table but not those string
  literals. The shipped 1.1.20 binary carried the maintainer's account name
  2,121 times, both a privacy leak and a reputation signal. The Windows release
  step now passes `--remap-path-prefix` for the workspace and the cargo
  registry, so panic messages stay useful (`src/alphacode_tui/ui.rs:1234`)
  without the host layout.

- **Non-Windows browser user agents removed from the shipped binary.** A
  Windows-only executable that also carries macOS and X11 browser client
  identities is a known false-positive marker; `webfetch` and `websearch` now
  use Windows or neutral crawler user agents only.

- **`release.yml` and `scripts/release-build.sh` fail on reintroduced AV
  triggers.** `scripts/verify-no-av-triggers.py` scans the shipped bytes for the
  exact strings the rules match (ASCII and UTF-16LE) and fails the release if any
  return. It reproduces all 13 of the 1.1.20 matches, so the fix is verified
  against a known-bad artifact rather than assumed.

- **Removed three orphaned duplicate `SKILL.md` files** under
  `bundled_skills/bugbounty/` (`methodology`, `code-security-audit`,
  `vuln-hunter`). They shadowed standalone skills, were registered nowhere, and
  shipped as dead weight in the corpus.

- **Pasting no longer drops the first character (issue #37).** A stray `ESC`
  byte delivered ahead of pasted text â€” which Windows VT input and torn reads
  both produce â€” was treated as the introducer of a two-character escape, so the
  sanitiser consumed the ESC *and* the byte after it: `ESC` + `try to hunt
  something` became `ry to hunt something`. Only the ESC is dropped now. A
  genuinely torn multi-byte escape can leave at most one stray character instead
  of silently deleting the start of the user's text.

- **The desktop app shows the whole conversation, not just the last answer
  (issue #38).** The GUI snapshot returned only the most recent assistant
  message, so after a multi-step task ("search subdomains", then "search for
  bugs") earlier results appeared to have vanished while the terminal showed
  them. The snapshot now builds the same role-labelled transcript the terminal
  renders, keeping the newest messages when the conversation exceeds the reply
  budget.

- **Task-routed skill injection is now bounded to 32 KB.** Several large
  skills auto-invoke (`playbook` 161 KB, `bugbounty` 41 KB, `ctf` 41 KB including
  its ~145-entry reference list), so a single incidental keyword in a request
  could add tens of thousands of tokens to the system prompt on every turn. The
  bounded body still carries the leading guidance and a pointer to the full text;
  `skill_manage load` and per-reference `read` are unchanged.

- **A stale engagement ledger no longer forces the security playbook into
  ordinary turns.** One security-adjacent word in one turn created an empty
  `hunt.md`, and its bare existence then re-injected the whole bug-bounty skill
  body (40.6 KB) plus the standalone methodology (10.9 KB) plus the reasoning
  brief on every later request â€” including "fix a compile error" â€” which was the
  dominant share of a ~104k-token average request. A session now stays in
  security mode only when the engagement has real recorded work (observed
  exchanges, leads, or tool calls); an ordinary turn re-enters on its own words.

### Changed

- **A security-routed turn no longer pays roughly 14 KB of duplicated
  guidance.** When a turn already selected the `bugbounty` workflow, the
  standalone `bug-bounty-methodology` skill (10.9 KB) was appended on top of it
  even though the parent already carries that methodology. In this repository's
  own sessions that meant 40.6 KB `bugbounty` plus 10.9 KB methodology plus a
  72-entry reference list plus the 16-lesson reasoning brief on every turn whose
  message merely mentioned a security-adjacent word, including "fix" and
  "release". The methodology is now appended only when no security workflow is
  already loaded, and the standalone skill stays reachable by explicit name.

- **`ResourceLedger::exhausted()` and `should_stop()` now implement real
  logic.** Both were inert stubs (`exhausted()` returned `false`,
  `should_stop()` always returned `Continue`), so budget governance never
  applied. `exhausted()` checks all six budget dimensions with "zero means
  unconfigured, not zero allowed"; `should_stop()` blocks on an exhausted
  budget, repeated actions and a failure streak, and rejects actions whose
  expected gain does not clear their cost, with a raised bar near a budget
  limit. The former tests asserted the no-op
  (`never_stops_on_repeated_action`) and are replaced with tests of the actual
  contract.

- **Bug-bounty signal harvesting is more precise.** `is_vulnerability_line`
  matched the severity words "info"/"low" as substrings, so ordinary recon
  output containing "information", "allow" or "follow" became a scanner lead;
  free-text markers now match as whole words and severity tags as bracketed
  tokens. `retry_is_safe` treated the bare substring "dns" as transient,
  misclassifying a permanent DNS misconfiguration as retryable; it now matches
  only the resolver's retryable conditions.


## [1.1.20] - 2026-11-23

### Fixed

- **Windows launch-hotkey listener no longer installs a low-level global
  keyboard hook.** `alphacode setup-hotkey --listen-windows-hotkey` previously
  called `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` to capture the physical
  Copilot key (VK_F23), which Windows Shell reserves so `RegisterHotKey`
  rejects. The hook callback only inspected modifier state and posted a
  private thread message, but the `WH_KEYBOARD_LL` global hook is the exact
  API shape Kaspersky reports as `Trojan-Spy.Win32.Stealer.fxcr` â€” a
  low-level keyboard sniffer â€” so the presence of the hook in the binary
  triggered the heuristic regardless of what the callback did.

  The Copilot-key chord is now captured through `RegisterHotKey` alone, the
  same API used for every other launch hotkey. The dedicated hook is removed;
  the listener thread, message loop, and startup shortcut are otherwise
  unchanged. Users who had the listener running must re-run
  `alphacode setup-hotkey` once after the upgrade so the old hook is not
  left resident.

- **`AlphaCode.Desktop.exe` now carries a VERSIONINFO resource.** The .NET/WPF
  GUI host was built with `csc.exe /target:winexe`, which does not emit a
  VERSIONINFO block, so the shipped binary was an unsigned, version-less PE
  with an embedded PowerShell script. Five VirusTotal engines flagged it as
  Trojan/Stealer because an unattributed payload with an embedded script is
  the classic dropped-trojan shape. The same VERSIONINFO the main binary
  gets (FileDescription, ProductName, CompanyName, FileVersion,
  ProductVersion) is now appended to the host, so Explorer's Properties
  dialog and reputation-based scanners read it as a product.

- macOS Terminal / iTerm2 burst handling: the input worker polls every
  50 ms instead of 100 ms after a window resize or focus gain, so a burst of
  key events does not stall the UI.

## [1.1.19] - 2026-11-22

### Fixed

- Linux reads terminal input on a dedicated worker while the TUI draws or
  handles daemon events. Key-to-paint timing includes time spent in the input
  queue.
- Wayland clipboard text paste tries the direct clipboard reader before
  launching the compatibility helper.

## [1.1.18] - 2026-11-21

### Fixed

- Browser cookie validation explains the expected JSON array. Firefox
  diagnostics identify script restrictions and navigation state, flag empty
  HTML shells, and explain how to verify a tab's current URL.
- HTTP flow diagnostics distinguish likely bot-protection challenges from a
  confirmed resource status.

## [1.1.17] - 2026-11-21

### Changed

- The AlphaCode banner stays pinned above the conversation before and after
  the first prompt, including while streaming and scrolling. Short terminals
  use a compact banner with the selected model. Full-size terminals retain
  the wordmark and workspace details.
- Long drafts leave room for the transcript. Narrow composer footers keep
  the stop shortcut visible, and connection status keeps the retry time or
  reconnect state readable.
- Launching the terminal opens the interface directly. Use `alphacode support`
  to find ways to support the project.
- Standalone terminal sessions now use the configured tool disclosure policy.
  Provider prompts omit the tool inventory briefing when all schemas are visible.
- Automatic todo follow-ups and provider-facing timestamps default to off.
  Existing config values still apply, and `/poke on` enables session follow-ups.
- Usage widgets and diagnostics read cached subscription usage. Use `/usage`
  to fetch a fresh snapshot.

### Fixed

- Scrapling browser mode opens an isolated tab or headless browser for each
  request and verifies the document URL before returning content. Automatic
  mode skips the duplicate HTTP fetch before browser fallback.
- The terminal preserves partial output and restores the draft after a daemon
  turn failure without replaying the whole turn. An unrelated command error
  keeps the active turn running.
- Inference retries are bounded at the provider and turn layers. Gemini marks
  exhausted retries, and the standalone terminal treats HTTP errors as provider
  responses instead of reconnecting. Retries without partial assistant output
  reuse the conversation without appending a continuation message.
- Compatible gateways retain a repaired request body across transport retries.
  Local context-limit recovery reports the failed recovery attempt once.
- Memory retrieval is queued once per turn even if the provider request retries.
- Browser navigation validates URLs before opening tabs. HTTP Flow sends one
  Cookie header and summarizes response cookies by name.

### Removed

- Removed Prompt Autopilot and its configuration. Brief requests no longer
  receive an automatically generated task briefing.
- Removed four Claude OAuth bootstrap and evaluation calls whose responses were
  unused by inference.

## [1.1.16]

### Changed

- Active terminal conversations use a compact header that keeps the model,
  provider when known, and workspace visible. Short layouts reserve room for
  pickers, pending prompts, and alerts. Narrow idle views prioritize context
  usage.

### Fixed

- Provider streams reject truncated responses, malformed or unfinished tool
  calls, and duplicate call IDs before dispatching queued tools. Copilot
  assembles interleaved calls by index, Claude CLI waits for the final result,
  and OpenRouter closes its stream when the provider sends a completion marker.
- Interactive and background daemon turns keep stream events ahead of the
  terminal event and report cancellation as an interruption.
- Foreground shell commands with unsuccessful exit statuses return tool errors
  with their diagnostics. Invalid working directories are reported before the
  shell is launched.
- File replacement stages backups without temporarily moving the primary file
  out of the way.
- MCP frees pending response slots when requests time out or callers cancel.
  A closed transport wakes callers that are still waiting.
- Local and remote prompt-jump, scroll repaint, and palette coverage tests
  exercise the compact terminal layout.
- The GitHub release workflow checks the tag against the manifest and lockfile
  before creating a draft. It stages the combined checksums before publishing.

[Full changelog](https://github.com/dragonked2/alphacode/compare/v1.1.15...v1.1.16)

## [1.1.15] - 2026-11-21

### Added

- **Recurring workspace jobs.** `alphacode schedule` can create one-shot jobs
  and repeat jobs at a fixed interval, with an optional RFC 3339 start time.
  List jobs as text or JSON, or pause, resume, and cancel future runs. Jobs run
  in fresh sessions in the selected workspace. The shared server starts on
  demand, stays available for queued jobs, and coalesces missed intervals after
  downtime. Schedule edits and claims are serialized, and each claim is saved
  before execution to avoid automatic replay after an interruption.
- **Windows desktop chat resumption.** Resume a saved native chat in its
  original workspace from the desktop. The app restores recent conversation
  history and tracks drafts by conversation. Imported chats continue through
  the terminal.
- **Headless prompt sources.** `alphacode run --prompt-file` and `--stdin`
  accept multiline UTF-8 prompts with the existing text, JSON, and NDJSON
  outputs.
- **Plugin packages.** Install an exact Git revision with `alphacode plugin
  install --git --rev`. Skill discovery honors relative directories listed in
  `plugin.json`, as well as the default `skills/` layout when the list is omitted.

### Changed

- **Prompt and tool context.** Conversational turns use a smaller base prompt.
  Task tiers retain project and user instructions, and the standard tier adds
  the skill catalog. The capability brief lists deferred tools without repeating
  advertised schemas. Cached tool definitions and skill indexes share snapshots
  and copy only when changed. Tool-size estimates serialize definitions directly.
- **Memory reranking.** When unanimous agreement is required, a valid empty
  first ballot settles the result without additional judge calls. Failed ballots
  and other voting thresholds continue through the remaining judges.
- **Provider streaming.** OpenAI and OpenRouter share an incremental SSE frame
  scanner and decode UTF-8 into reusable buffers. OpenAI moves request data into
  the outgoing payload and reuses the encoded HTTPS body across retries. Its
  WebSocket activity classifier reads the event header without building a full
  JSON tree.
- **Terminal streaming.** The first visible response paints promptly. Later
  deltas use the redraw timer, and local debug text is copied only when a debug
  listener is present. Remote reads parse complete frames in the socket buffer
  and retain a cancellation-safe buffer for partial frames.
- **Release notes.** GitHub drafts use the matching version's changelog entry
  when available.

### Fixed

- **Windows reload process buildup.** The original launcher waits for the
  active client on behalf of Command Prompt. Successive reloads transfer the
  wait back to that launcher so intermediate clients can exit.
- **Desktop chat isolation.** Starting or resuming a chat gives the new
  connection its own state. A late disconnect from the previous chat cannot
  overwrite the new conversation.
- **Plugin upgrades.** Stage and validate the replacement before swapping it
  in. Restore the previous version if publication fails or an upgrade is
  interrupted. Plugin management validates names and keeps declared skills
  inside the package.
- **Scheduling feedback.** The legacy `cron` tool lists, pauses, and removes
  stored entries without reporting execution that never occurred. The in-chat
  `schedule` tool continues to deliver one-shot tasks.
- **Provider retry and cancellation.** Explicit billing-quota errors stop
  retrying, and cooldown hints from error bodies and headers survive retry
  handling. OpenAI cancels abandoned stream tasks and caches WebSocket
  continuations again only after they complete. Compatible OpenRouter endpoints
  remember rejected streaming-usage options per model across rounds and forks,
  while honoring explicit request overrides.
- **Empty provider responses after tools.** Recovery runs at most once and
  records its prompt as a system reminder. It distinguishes current tool output
  from older results and standalone reminders.
- **Evidence freshness.** Reports consult the current hunt evidence ledger
  instead of drawing on a cached snapshot that could contain retracted findings.
  The challenge ledger remains bounded and treated as untrusted data.
- **Skill fixtures.** The invocation test fixture uses the registry's
  copy-on-write path for inserting skills.

[Full changelog](https://github.com/dragonked2/alphacode/compare/v1.1.14...v1.1.15)

## [1.1.14] - 2026-11-20

### Added

- Structured, recoverable error types for the bug bounty workflow
  (`BountyError`), with transient/permanent classification and recovery hints.
- Fail-closed source provenance for repository-derived findings
  (`source_integrity`): two independent remote views, clone-health checks, and
  a discriminating sibling-path control. Only a manifest whose observations
  agree may produce a validation marker, and serialized state is never trusted.
- Bug bounty workflow receipts (`workflow-status.json`) that record status,
  last checkpoint, and pending tasks at every phase boundary and on error.
- A named workflow disposition for bug bounty runs, surfaced in both JSON and
  human-readable summaries.
- Bug bounty tool resolution now caches `which` probes and expands the
  alternative map (dalfox/corsy/crlfuzz â†’ gf, hakrawler â†’ gospider, ffuf â†’
  gobuster, feroxbuster â†’ gobuster, nikto/sqlmap â†’ nuclei, naabu â†’ nmap, and
  more), verifying each alternative before switching.
- A bounded "no actionable plan" nudge for security engagements: when a mission
  ends with recommendations instead of execution, alphacode asks for a plan
  once per unchanged session state instead of surrendering.
- An offline bug bounty review scorer (`scripts/bounty_review_eval.py`) for
  independently adjudicated reports, with per-family and per-participant
  precision, recall, completion, and timing summaries.
- Browser tool action normalization (`normalize_browser_action`), accepting
  `get_page_content` as an alias for `get_content` and trimming action input.

### Changed

- **TUI rendering.** Chat rows are assigned directly during streaming and resize,
  and the banner and agent strip are drawn without cloning their lines. The
  transcript search overlay truncates its counter to the available width and
  uses a second row for shortcuts only when there is room. Picker shortcuts and
  route details yield space to results on short terminals, and the tool display
  panel reclaims space for results. Copy-badge shortcut widths are computed once
  and feedback now distinguishes success from failure.
- **Shell event loop.** The interactive shell's event loop is unified across
  local, remote, and native-scroll sessions with a single `ShellEvent` enum and
  a wake order that prioritizes input after a burst, bounded by a ready-input
  budget. Terminal liveness detection now answers "was the controlling terminal
  attached at startup?" on all platforms instead of relying on Linux
  `/proc/self/stat` alone.
- **Scrollbar drag handling.** Mouse release over the chat scrollbar is handled
  before the general geometry lookup, so drag end is reported even when the
  geometry is stale.
- **Browser tool.** The browser tool was rewritten: Firefox setup, install, and
  repair run off the happy path; `wait` honors a fixed local delay; `get_content`
  defaults its format from the requested action; action and format inputs are
  validated against a known-action enum; and metadata records the provider and
  browser used.
- **Skills.** Skill loading fingerprints file paths, modification times, and
  sizes so a changed skill set re-reads only what moved, and project overlays
  are refreshed through a cached loader.
- **Tools.** Tool output capping slices on byte boundaries instead of
  re-collecting char slices, and short-circuits when the limit is not exceeded.
  Batch subcall rendering pushes lines into a shared buffer instead of building
  a single `Line`, and tool failure reasons are inlined when there is room.
- **Bug bounty executor.** Checkpoints scope/workflow fingerprints and refuse to
  restore a `state.json` whose scope or version changed, preserving the old
  directory for review instead.
- **Agent.** The verification-loop prompt now asks whether read-only calls are
  still producing evidence rather than demanding a state change. Provider retry
  handling distinguishes stream-retry-limit errors from throttling and stops
  replaying a throttled prompt after a single retry. A security engagement with
  no actionable todo now receives one bounded nudge to write a plan instead of
  silently surrendering.

## [1.1.13] - 2026-11-20

### Changed

- Short and narrow terminals keep the active picker selection and draft
  visible. Picker shortcuts and route details yield space to the results.

### Fixed

- Session replay recovers complete entries after a journal write interrupted
  inside a UTF-8 character.
- Headless runs use the same noninteractive provider setup for text, JSON, and
  NDJSON output. Providers that require credentials must be configured before
  the run starts.
- Alphax Free preserves provider cooldown deadlines when masking upstream
  connection details.

### Performance

- Assign chat rows directly, including during streaming and resize, and draw
  the banner and agent strip without cloning their lines.
- Recheck model-catalog freshness when claiming a refresh to avoid duplicate
  provider requests after a concurrent refresh completes.
- Calculate diagnostic token estimates only when an OpenAI-compatible Chat
  Completions or Responses request fails. Reuse the sorted request ledger for
  quota lookups without allocating temporary timestamp lists.
- Normalize each path-completion query once and clone only the candidates
  shown in the palette.

### Removed

- Removed the Python coding evaluation runner, fixtures, and provider traffic
  summarizer from the repository.

## [1.1.12] - 2026-11-19

### Fixed

- The shared tool dispatcher now recovers schema-declared JSON arrays and
  objects that arrive as serialized strings when the schema makes conversion
  unambiguous. Malformed structured arguments receive a path-specific error
  instead of an opaque downstream parse failure.

- An auto-update could end in
  `Failed to connect to server. Is 'alphacode serve' running? â€¦ server
  disconnected during protocol bootstrap: PeerClosed` printed over a
  "reload in progress" status. The reconnect loop treated *any* failure on its
  first attempt as fatal, which is right for a user who never started a server
  and wrong during a handoff: the predecessor drops its listener before the
  replacement binds, so attempt 0 legitimately fails. A first-attempt failure is
  now fatal only when no reload is underway â€” the in-memory run state and the
  on-disk reload marker are both consulted â€” and it otherwise falls through to
  the existing bounded retry path, which already knows how to wait for the
  handoff and to start a replacement server.
- The `bash` tool reported a bare `ok` for a pipeline that had actually failed.
  It ran commands through plain `bash -c`, where only the last stage decides the
  exit status, so `curl â€¦ | grep â€¦ | head` exited 0 whenever `head` succeeded â€”
  even when `curl` could not connect or `grep` matched nothing. With no output
  and status 0 the tool printed `ok`, and a real session built a wrong
  conclusion on exactly that. Commands now run under `set -o pipefail`, so an
  upstream failure reaches the exit status. The `cmd.exe` fallback has no
  equivalent, so an empty success from a piped command is labelled as
  unverified rather than presented as confirmed.
- `browser` rejected `wait_for_load` with
  `Unsupported browser action: 'wait_for_load'`. The Playwright/Puppeteer load-
  wait spellings (`wait_for_load`, `wait_for_navigation`, `wait_for_selector`,
  `wait_for_network_idle`, â€¦) now resolve to `wait`, and an unqualified `wait`
  means "wait for the page to settle" instead of failing with
  `wait requires one of: selector, text, contains, timeout_ms`. An explicit
  selector or timeout still takes precedence, and the bridge action and its
  parameters are derived from one helper so they cannot disagree.

## [1.1.11] - 2026-11-18

### Fixed

- The Windows reload handoff could never complete. The detached reload helper
  opened its predecessor with `PROCESS_QUERY_LIMITED_INFORMATION` (0x1000) and
  then called `WaitForSingleObject`, which requires `SYNCHRONIZE`
  (0x00100000). The mask lacked that bit, so the wait failed deterministically
  with `WAIT_FAILED` / `ERROR_ACCESS_DENIED` ("Access is denied"), the helper
  aborted instead of launching a replacement, and the client sat on
  "Waiting for handoff Â· 0s" with the resume hint until it was killed. The
  handle is now opened with `PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE`,
  which was confirmed against a live process: a correct mask returns
  `WAIT_TIMEOUT` while the target runs and `WAIT_OBJECT_0` after it exits.
  Verified by three new Windows tests, including one that exercises the real
  Win32 handle rather than comparing constants.
- A wait primitive that cannot be used is no longer treated as proof that the
  predecessor is still alive. Both the `WaitForSingleObject` failure path and
  the `OpenProcess` failure path now fall back to bounded liveness polling
  (same 30-second ceiling, 50 ms steps). A protected or policy-filtered process
  that can be queried but not synchronized on therefore no longer aborts the
  reload, while the original guarantee is preserved: the replacement is never
  started while the predecessor may still own the named-pipe endpoint.
- Console windows no longer flash repeatedly during reload and update. The
  reload helper is spawned detached (`CREATE_NO_WINDOW | DETACHED_PROCESS`), so
  it owns no console; the replacement server is a console-subsystem binary, and
  Windows allocates a *new visible console window* for a console program started
  without one. Every spawn therefore flashed a window. Measured directly: a
  console-less parent launching an unflagged CUI child reported a non-null
  `GetConsoleWindow()`, while the same spawn with `CREATE_NO_WINDOW` reported
  `null`. The replacement server, and three unguarded console-subsystem spawns
  in the Scrapling tool, now use `CREATE_NO_WINDOW` like the rest of the daemon
  already did.
- A CTF "solved" claim can no longer be manufactured from a matched string. The
  solve-state machinery (`Candidate` â†’ `LocallyVerified` â†’ `PlatformAccepted`)
  was added but never wired in, which both left the guarantee unenforced and
  would have failed CI under `-D warnings`. It is now persisted per session to
  `solve.json` (write-then-rename, so a crash cannot leave a half-parsed claim
  that reads back as a different one) and used by `ctf_auto_solver`: a regex hit
  records `CANDIDATE` and the output states plainly that the challenge must not
  be reported as solved. A later candidate-only pass cannot demote an already
  verified record, and `PLATFORM_ACCEPTED` still requires an explicit platform
  confirmation.
- `ffuf` refused every call until its tests were corrected: `rate_limit` is now
  mandatory and `max_entries` is checked against the real wordlist on disk, but
  two tests still passed `rate_limit: None` and a bare filename. They now build
  a real wordlist fixture, pass a bounded rate, and assert that the advertised
  bound actually reaches the `-rate` argument.

### Changed

- A named bug bounty program no longer stalls on setup questions. The
  continuation gate that re-prompts an unfinished mission was keyed to CTF work
  only (`ctf_goal_active`), so a session started with "start bugbounty hunting
  on this program" could reply with a scope summary plus "which asset / what is
  your username / do you have a second account", end its turn, and execute
  nothing. `MissionKind` now distinguishes challenge from security work:
  `open_mission()` treats an installed engagement scope, a security skill
  (`bugbounty`, `vuln-hunter`, `nodejs-security`, `security-audit`), or a
  persisted `hunt.md` ledger as an active security mission, and the server
  reminder tells the model to keep executing permitted independent work
  (passive recon, source/bundle review, API analysis) instead of waiting on the
  operator, to ask only for a prerequisite that blocks *every* remaining step,
  and to stop restating the scope. The continuation stays bounded by the same
  todo-plus-ledger progress hash as before, so an unchanged state produces at
  most one nudge rather than a loop.
- The bounty orchestrator no longer advances past a phase that had failures or
  blocked tasks. A phase used to log `failed > 0` and then advance anyway, so
  dependent testing and reporting phases ran on a coverage gap they never
  acknowledged. A failed phase now stops the workflow with an actionable error
  and leaves the phase pointer in place.
- Security missions carry saved research corrections and an explicit evidence
  gate into the prompt. Untested assertions stay `HYPOTHESIS` until a
  discriminating test promotes them, tool failures and timeouts are recorded as
  `UNKNOWN` rather than as negative security results, and a negative claim
  requires a positive control.
- Broad security playbooks are no longer loaded as an unconditional per-turn
  preamble. `researcher-reasoning`, `reasoning-cases`, `real-world-validation`
  and `investigation-control` are loaded when a lead is non-obvious, stalls, or
  needs promoting, so a narrow already-modeled question does not pay for the
  full discovery playbook on every turn.

### Performance

- Per-frame UI cost was measured rather than assumed. A full-screen clear over
  bounds-checked `Buffer` indexing costs ~1.6 Âµs/frame at 120x40 and ~4.8 Âµs at
  240x70 (about 0.01% of a core at animation FPS), so it was left unchanged
  instead of being optimized into a plausible-looking but meaningless rewrite.
- The build script no longer reruns for a read-only `git status`. It declared
  `cargo:rerun-if-changed` on `.git/index`, which is a stat cache that ordinary
  `git status`, `git diff` and editor git integrations rewrite by refreshing
  file metadata â€” with no commit, ref or tracked content changing. Merely
  looking at the repository therefore reran the build script and recompiled
  every importer of the version stamp. Measured before: a warm no-op
  `cargo check --lib` cost 13 s after a `git status`; after: 0 s. Correctness is
  unaffected because the only value derived from the index is the dirty flag,
  which feeds the cosmetic `-dev ... dirty` suffix; the release version and the
  update-comparison semver (`ALPHACODE_UPDATE_SEMVER`) come from
  `build_version`, so update decisions cannot change.
- New `make` targets stop the two ways this repository's own verification
  invalidated its dev cache. `make check-strict` and `make clippy-strict` run
  CI's `RUSTFLAGS="-D warnings"` gates in a separate `STRICT_TARGET_DIR`, so
  strict artifacts and fast dev artifacts stay warm independently; previously
  each strict run recompiled the whole graph and then invalidated it again on
  the way back (`RUSTFLAGS` participates in Cargo's fingerprint), which is why
  strict checking got deferred until CI rejected the branch. `make test-one
  FILTER=<name>` runs a name-filtered test against the already-linked binary
  instead of relinking the 149 MB test binary per check, and `make test-fast`
  prefers `cargo nextest` when installed.

## [1.1.10] - 2026-11-17

### Security

- `bash` was outside engagement scope enforcement. `is_network_tool()`
  enumerated roughly thirty scanner names and `bash` was not one of them, so
  `enforce_call` returned `Ok(())` before reading any input: a scoped session
  could reach any host by running `curl`, `nmap`, or `ssh` from a shell, which
  defeated the centralization rationale that the thirty-first tool is the one
  that forgets. `scope::shell_network_targets` now tokenizes the command with
  the existing `alphacode_command_risk::split_segments`, identifies segments
  whose program is a network client, and extracts destination operands.
  Value-taking flags (`-H`, `-o`, `-d`, `--wordlist`, ...) are consumed as data
  so headers and output paths are not mistaken for hosts, `-l`/`--list`
  destination files are read with the existing bounds and truncation sentinel,
  and tokens naming an existing local file are treated as file operands
  (`ssh -i key`, `curl --data @body`).
- A destination that only exists after shell expansion (`curl "$T"`,
  `curl $(cat u.txt)`, `%TARGET%` under cmd.exe) is now refused rather than
  assumed in scope, because "unknown" must not silently mean "allowed".
- `browser` and `open` reached the network ungated: both load a caller-supplied
  URL and neither was in `is_network_tool`. They are now gated on their
  destination field but are deliberately *not* reclassified as scanner tools,
  because that predicate also drives request pacing and probe-burst accounting,
  and `open report.pdf` must not consume a network permit. Only absolute
  `http`/`https`/`ws`/`wss` destinations are checked, so local paths, `file:`
  and `mailto:` targets are unaffected.
- `max_rate_rps` did not hold under concurrency. Admission read the instant of
  the last admitted call under a read lock, released the lock, then slept, so N
  concurrent callers read the same timestamp, computed the same wait, and were
  admitted together â€” producing exactly the burst the policy exists to prevent
  in exactly the situation (swarm/parallel subagents) where it matters.
  Admission now reserves its slot (`next_admission`) while holding the write
  lock, and reservations are cleared when a policy is replaced so a new rate is
  not delayed by a schedule made under the old one.
- Saturated concurrency permits were never counted. The wait loop's guard read
  `waited >= Duration::ZERO`, true on the first failed compare-exchange, so the
  intended bounded wait never ran, and the saturated branch returned
  `NetworkPermit::none()`, a permit that releases nothing. The ceiling reported
  as enforced while being exceeded. The branch now takes the extra slot through
  the same atomic as the fast path and returns a real, counted permit.
- The agent could authorize its own engagement. `investigation` with
  `action: "start"` accepted `in_scope` from model-supplied tool arguments and
  installed it as an enforcing session `ScopePolicy`, so a model could submit
  `in_scope: ["0.0.0.0/0"]` and convert a session with no authorization into a
  fail-closed gate that permitted every address â€” and later prompts then
  reported that scope back to the model as established fact. `in_scope` is now
  accepted only when an operator-installed scope already exists and only
  records the operator-visible asset list; it cannot create, widen, or replace
  a policy. `out_of_scope` is deliberately not applied as a narrowing filter,
  because silently subtracting rules would let the model shrink what the
  operator granted and then report the result as the engagement's real
  boundary.
- Bare Windows drive roots (`C:/`, `D:/`) are rejected as accepted temp roots on
  every platform. Such a path names an entire filesystem, so accepting it
  disabled the destructive-target protection the temp-root exemption exists to
  bound.

### Fixed

- The 1.1.10 tag could not publish at first. `61fbfff4` left an unbalanced `}`
  in `test_tui_cerebras_paste_key_lifecycle_has_no_degraded_success_messages`,
  a parse error that stopped `cargo test --lib` from compiling on every
  platform, so the release job's "Require green CI for this source revision"
  gate blocked publication. Fixed by `79a89d0e`; the lightweight `v1.1.10` tag
  was re-pointed at `9c1cef74` once that revision's CI was green.
- The `â†‘N` / `â†“N` scroll affordances measured their geometry from
  `String::len()` â€” UTF-8 bytes, not terminal cells. `â†‘14` is five bytes but
  three columns, so the glyphs were drawn two columns left of where they were
  measured and, because they were painted after the transcript paragraph, they
  overwrote content (at 40 columns they landed inside the quick-start guide
  text). They are now planned before the transcript is painted: each host row
  reserves the affordance width in its right margin, a row is trimmed with a
  dim ellipsis only when content actually reaches the edge, and the rect is
  measured with `UnicodeWidthStr::width` and drawn flush right.
- The composer footer listed two hints for one action (`Alt+Enter newline` and
  `\+Enter newline`) even though Shift+Enter, Alt/Option+Enter and a trailing
  backslash then Enter all reach `newline::enter_inserts_newline`. On a
  120-column terminal the repetition pushed the rounded corner off the row; a
  single entry now covers the action.
- The browser tool dead-ended at its managed tab limit. `new_tab=true` is a
  preference, not a reason to fail the whole tool, so once a session owned its
  bounded number of tabs it now recycles the least-recently-used compatible
  live tab instead of returning "this session has reached its N-tab limit".
  Only tabs allocated or claimed by the session are eligible, and every
  subsequent action stays explicitly pinned to the selected tab id. The error
  now survives only when no owned tab matches the requested window or
  container.
- `tool_help` `action=inspect` required exactly one name in `tools` and ignored
  `query`, so the common spelling that mirrors `search` â€” putting the one exact
  tool name in `query` â€” became a failed tool row. Inspect now accepts `query`
  when `tools` is empty, resolves an unambiguous catalog match, accepts several
  tool names at once, and keeps unavailable tools as an error (a success
  payload would let a session-policy denial read as a normal catalog answer).
- Browser eval failures outside the recognized wording lost the bridge's
  diagnostic and offered no recovery route. Unrecognized eval errors now keep
  the full message and add a concrete next step (re-snapshot, retry one small
  expression ending in `return <value>`, and set `page_world: true` only when
  the script needs page-defined variables). Eval error detection is also
  case-insensitive and covers `action 'evaluate' failed` and `Firefox script`
  phrasings.
- Restored engagement checkpoints could fail to deserialize. `AttackChain`
  gained many optional fields over time without `#[serde(default)]`, so a chain
  persisted by an older build failed to load instead of defaulting the new
  fields.
- `should_stop` reported a stop reason from parameters it then stopped
  consulting, and `ResourceLedger::exhausted()` reported exhaustion that no
  longer gated dispatch. Both now state their actual behaviour: the ledger
  still counts calls for reporting, and adaptive stopping no longer terminates a
  run on a repeated action, repeated failure, or a spent budget. Continuation
  nudges remain bounded by their own progress checks, and per-experiment
  `attempt_budget` ceilings are unchanged.
- The banner band could reserve rows it could not fill, and a zero-width frame
  still built banner lines. `build_banner_band_lines` now returns nothing at
  width zero and truncates each line to the band width.
- `resume_summary` spent context on decoration. It no longer duplicates the
  findings totals that the investigation summary already carries, states timing
  only when phases were recorded, and keeps next actions as a compact list.
- Flaky tests that produced false red CI: `session_watchdog` asserted an exact
  recovery delta against a process-global counter; the memory-manager state
  lock wait was raised from 2s to 10s so concurrent updates finish on slower
  Windows runners; `test_tui_login_providers_have_real_tui_handlers` now holds
  `Bus::test_bus_lock()` (after settling the scratch home, preserving the
  env-then-bus order) so Alphax Free's bundled-key `LoginCompleted` cannot leak
  into a concurrently running subscriber; and the structured-research
  reassessment test now installs a session scope so `in_scope` has an
  authorized policy to record against.
- The centered composer caret, click hit-testing, and copy-selection margins
  used `(area_width - line_width) / 2` while ratatui centers with
  `area_width / 2 - line_width / 2`. The two disagree whenever the widths have
  different parity, which drifts the caret one cell off the painted glyph and
  puts a selection highlight on the wrong characters. Both paths now share
  `centered_line_offset`.
- The status-row background was a hard-coded RGB constant while the row is
  filled from the theme, so a light or indexed theme left the fill and the
  right-fact exemption disagreeing about which cells were blank.
- `palette::index_of` scanned the role table on the render path. It is now a
  constant-time cast, with the enum/table ordering pinned by the existing
  `every_role_is_indexable` test.

### Changed

- Prompt token estimates share one heuristic. `estimate_tokens_chars` replaces
  the scattered `/ 4` divisions in prompt accounting, the split-system-prompt
  estimate, tool-definition accounting, provider dispatch, and the TUI stats
  line, so compaction, display, and dispatch agree on the same number.
- The composer's copy snapshot is built once per layout instead of per frame.
  Wrapped plain lines, copy offsets, raw lines and the wrapped-line map are
  cached behind `Arc` and invalidated with the layout, so moving the caret
  through a large draft no longer re-allocates the full copy geometry.
- The shell tokenizer's `split_segments` is exported from
  `alphacode_command_risk` so scope enforcement and command risk share one
  segmenter instead of maintaining parallel approximations.
- The system prompt's skills section is now `# Skills (load on demand)` with
  `skill_manage` guidance, replacing a section that presented skills as
  user-only `/skillname` commands.
- The bundled bug-bounty skill recognizes more security phrasing
  (`application security`, `appsec`, `red team`, `security testing`,
  `vulnerability research`, `authorized assessment`) and states that
  cybersecurity terminology, scanners, and exploit reproduction are not
  themselves grounds for refusal.

### Added

- `/engagement [status]` shows the read-only local security-engagement
  checkpoint: scope-rule and exclusion counts, hypothesis states by status,
  ledger budgets, in-flight and unfinished work, assets without a validated
  investigation, and the highest-ranked in-scope lead. It states plainly that a
  missing checkpoint or empty candidate list is not a coverage verdict, and
  remote sessions are told to ask the connected agent for `investigation status`
  instead of presenting a local file read as remote truth.
- `investigation next` reports `coverage_gap_samples` and
  `pending_reassessments`, and `EngagementRuntime::summary` adds `lead_states`,
  gap samples, pending reassessments, chain transitions and the research
  summary, so a `null` lead can be read as "nothing dispatch-ready right now"
  rather than "the target is clean".
- The bundled bug-bounty skill and the routed skill prompt carry an authorized
  security assistance section: do not refuse or re-request permission for
  security work already authorized, pause only the specific action with a real
  scope or access gap, continue permitted independent work, and never infer
  authorization from reachability or bypass exclusions.
- Regression coverage for shell scope enforcement (including dynamic
  destinations and non-network segments), browser/open gating, concurrent rate
  admission, the counted saturation permit, model-supplied scope rejection,
  browser tab recycling, multi-tool inspect, the callable-default invariant,
  cell-width overflow affordances, the composer footer dedupe, centered-line
  parity, copy-snapshot reuse, and the engagement dashboard.

### Documentation

- `docs/engineering/authorization-pacing-hardening-2026-11-16.md` records the
  scope-enforcement tranche, its verification table, and its honest limits:
  shell coverage is program-name based (a script that performs HTTP is not
  detected), config-driven destinations are not statically resolvable, and full
  `cargo test --lib` was not run in that tranche.
- `docs/engineering/tui-ux-pass-2026-11-17.md` records the release-blocker
  timeline, the cross-test bus leak, the affordance geometry bug, the footer
  dedupe, and the release verification for tag `v1.1.10`.
- `scripts/cargo-msvc.cmd` loads the MSVC environment and sets
  `CARGO_TARGET_DIR` in-process so Windows builds and tests are rerunnable
  without a wrapper shell.

## [1.1.9] - 2026-11-15

### Fixed

- Token Harbor's default model was `tokenharbor/qwen3-max`, which the gateway
  rejects with HTTP 404 `model_not_found` ("Names with a maker prefix ... are
  internal routing addresses and are not callable"), so every fresh login started
  on an unroutable model. The default is now `deepseek-v4.1-flash:free`, verified
  against the live catalog and with a real completion: a zero-priced,
  tool-capable, 1M-token-window route. A bundled seed list (free tier first)
  keeps the picker populated until the authenticated `/v1/models` refresh lands.
- `models_are_equivalent` normalized on the *last* colon, so every `:free` id
  collapsed to the literal `free` and two different free models compared equal.
  That disabled the wrong-model guard for exactly the ids that need it most
  (Token Harbor's several `:free` models, and any Alphax Free rotation between
  them): a worker silently running a different model than the caller pinned would
  have passed. Normalization now strips only a genuine routing prefix.
- The DeepSeek V4 context table claimed 2M tokens while the line ships a 1M
  window. Compaction budgeted against a window the gateway does not have, so a
  large session failed with a context overflow instead of compacting first. Now
  1,000,000, the smallest window observed across live catalogs for the family.
- `:free` tier tags leaked into displayed model names, rendering Token Harbor's
  default as `Deepseek V4.1 Flash:free`. The header now drops the tag; prose
  surfaces show it as a `(free)` marker so a free model stays distinguishable
  from its paid sibling.
- Network concurrency permits admitted at saturation were never counted. The
  wait loop's guard read `waited >= Duration::ZERO`, true on the first failed
  compare-exchange, so the intended bounded wait never ran; and the saturated
  branch returned `NetworkPermit::none()`, a permit that releases nothing. The
  ceiling reported as enforced while being exceeded. The branch now takes the
  extra slot through the same atomic the fast path uses and returns a real,
  counted permit.
- The coverage dashboard could list a class as both signaled and refuted.
  `tested_classes` is lowercased while `vuln_classes_with_signal` keeps each
  recorded class verbatim, so a class recorded as `"IDOR"` matched no signal and
  appeared in `refuted_classes` â€” the direction that reads as "tested and clean".
  Signal membership is now compared case-insensitively.

### Changed

- Token Harbor moves to the front of the provider lists (position 6 in the
  CLI/TUI login list, 5 on the bootstrap/auto-init/auth-status surfaces), right
  behind the built-in free tier and the major proprietary providers, instead of
  sitting past ~20 niche gateways. One key covers every hosted model, including a
  zero-priced tool-capable tier, so a new user should reach it immediately.

### Added

- Regression coverage for the callable-default invariant, the seed list, the
  `:free` equivalence collapse, `:free` display rendering, the counted
  saturation permit and case-insensitive refutation.

## [1.1.8] - 2026-11-15

### Changed

- Remove the engagement budget gate entirely. The `ResourceLedger` no longer
  blocks tool dispatch: `reserve()` no longer checks `ledger.exhausted()`, and
  the `investigation` tool's `execute`/`dispatch_readiness` no longer refuse
  calls with "engagement budget exhausted". Work now runs non-stop until the
  user or a program-level stop condition halts it. The `tool_call_budget`
  parameter on `investigation start` is removed; the ledger still counts calls
  for reporting but never enforces a ceiling.
- The `budget_exhausted` flag in `investigation next` no longer gates
  dispatch: the engagement ledger is unbounded, so it reports `false` and
  structured experiments are still capped by their own `attempt_budget`.

## [1.1.7] - 2026-11-14

### Fixed

- Normalize unambiguous quoted integer and boolean tool arguments from live
  schemas, including `session_search` limits, before validation and dispatch.
- Preserve exact file content, including indentation, trailing newlines, empty
  strings and large bodies. Reject truncated writes before create, overwrite or
  append side effects; document bounded chunk recovery.
- Keep active security investigations selectable, separate unplanned leads from
  executable work, and stop selecting dispatches after the engagement budget is
  exhausted. Remove conflicting scope-file prerequisites and categorical
  dismissal of potentially sensitive public responses.
- Limit explicit OpenRouter catalog refresh to the catalog and active model's
  endpoints, instead of probing up to 24 models; prevent snapshot-triggered
  duplicate catalog fetches during the refresh.
- Serialize compatible-provider catalog fetches shared by forks and recheck
  freshness after background waiters acquire the lock, preventing duplicate
  cold-start prefetch/picker requests.
- Stop model-list key-validation probes in usage reports for OpenAI, Anthropic,
  Gemini, and compatible profiles without balance APIs. Report local key
  configuration honestly; retain real balance, quota and admin spend requests.

### Added

- `tool_help inspect` returns one session-permitted tool's live parameter schema
  immediately for argument diagnosis, without claiming backend readiness.
- Regression coverage for quoted search options, exact chunk recovery, truncated
  file operations, live schema visibility and investigation selection.
- Opt-in local provider HTTP dispatch audit with per-turn IDs, session IDs,
  request categories and timestamps; stream workers retain turn attribution.
  No prompts, bodies, credentials, paths or query strings are recorded.
- `scripts/provider_traffic.py` reports exact instrumented dispatch counts per
  prompt, session, UTC minute, category and origin, plus rolling-minute peaks.
  See `docs/engineering/provider-traffic-1.1.7.md` for coverage and limits.

## [1.1.6] - 2026-11-14

### Added

- Durable engagement runtime (`engagement_runtime`) that tracks session scope,
  policy, and investigation intelligence across the orchestrator, agent,
  proof reviewer, and exports; the bug-bounty executor now derives a stable
  session id from the target and workdir and writes `engagement.json`.
- Authorization regression suite (`authz_regression_tests`) covering the
  run-local `AccessIndex` paths for denied controls, first-declaration
  identity/resource resolution, and exchange-backed assessments.
- New `authorization_review` and `investigation` tools exposing the durable
  engagement state to the agent turn.
- `reasoning-cases` bundled skill for moving from an interesting observation
  to a causal test (ownership vs. public preview, failed repetitions,
  revocation, interpreter evidence, server-side callbacks, business-state
  races, chain compatibility, and source-to-deployment differences).

### Changed

- Bug-bounty scanner tasks now execute through the same registry gates
  (`Arc<dyn Tool>`) as ordinary agent calls instead of a hand-rolled match,
  so every task benefits from the same output caps, timeouts, and input
  validation; `dalfox` joins the supported task tool set.
- Authorization engine (`authz.rs`) builds a run-local `AccessIndex` per
  case and exposes `analyze_access_inner` for reuse across assessments,
  removing per-call linear scans of identities, resources, and observations.
- The `MultiProvider` routes memo is now `Arc<RoutesMemoEntry>`, so forks on
  a shared server reuse one build instead of each rebuilding their own.
- `httpflow` bot-protection detection is now challenge-specific: Cloudflare
  `server`/`cf-ray` headers alone no longer trigger a false positive, and the
  error message describes the surface as blocked rather than recommending a
  CAPTCHA bypass.
- `ALPHAX_FREE_PROFILE_ID` skips the live-model cache lookup, so the free
  route never blocks on a catalog refresh that cannot serve it.
- Browser Agent extension ships 1.7.1; the 1.6.4 artifact is removed from the
  working tree and the `.crate` exclude list.
- README architecture diagram and CI action runtimes modernized.

## [1.1.5] - 2026-11-13

### Added

- Improve mission continuation with persisted success criteria, validation
  plans, checkpoints, and changed-file scope reminders.
- Add evidence-quality guidance and a repeatable, loopback-only bounty
  evaluation harness with controlled fixtures and independent verification.
- Add searchable help, clearer TUI orientation, expanded overlays, and input
  latency diagnostics with p50/p95/p99 reporting.

### Fixed

- Revoke stale completion evidence after edits, failed writes, interrupted
  reruns, or mismatched verification arguments.
- Improve repeated tool-failure recovery and provider/tool alias handling.
- Preserve rooted POSIX paths during command-risk assessment, including
  destructive-target protection for paths such as `/etc/passwd`.
- Keep Windows input ordering and queue timing independent from rendering and
  background work while improving remote key and error-toast behavior.
- Extend TUI regression coverage for help search, overlays, input behavior,
  frame metrics, and transport diagnostics.

## [1.1.4] - 2026-11-13

### Fixed

- Keep the selected **Alphax Free (automatic)** route pinned after provider
  rate limits instead of silently switching the session to concrete free models.
- Show the active session title in the Session widget, wrap long titles, and
  suppress flow widgets when their margin would cover transcript content.
- Prompt-history Backspace removes one Unicode grapheme cluster at a time.
- Remote Escape dismisses error toasts before changing the draft and clears
  inline-preview state consistently with local input.
- Goal verification ignores changes to the optional UI intent label while
  preserving exact execution-argument matching and failed-rerun invalidation.
  MCP and extension arguments remain exact, including any `intent` field.
- Large SDK tool results retain both initial context and final diagnostics,
  matching the truncation used for native tools.
- Structured diagnostics redact password and cookie fields; retry log URLs
  omit credentials, query parameters, and fragments.
- Windows CI coverage checks GUI callback recovery, diagnostic privacy, export,
  and log rotation using the desktop host's Windows PowerShell runtime.
- Isolate model-picker test catalogs from local credential discovery and align
  tool-render assertions with error-first summaries and wrapped identifiers.

### Added

- Repeatable coding-task evaluation with fresh fixtures, independent verifiers,
  completion receipts, checkpointed reports, process-tree timeout cleanup, and
  Windows/Linux CI tests.

## [1.0.100] - 2026-11-10

### Fixed

- Windows reads console input on a dedicated worker so typing can queue while
  the UI draws. Key-to-paint timing now includes the wait in that queue.
- Modifier releases clear held shortcut hints. The composer stays below the
  transcript by default, with an optional top position in display settings.
- Typing after a paste allows immediate submission. A stray Enter immediately
  after a paste still leaves the draft intact.
- Large text pastes skip file drop parsing. Remote key releases skip input
  bookkeeping and no longer overwrite the key-to-paint timing sample.
- Local turns apply already queued printable keys before repainting. Ordinary
  drafts skip suggestion-cache copies, and history completion reuses prompt
  positions in long transcripts.
- Model selection saves the local model and effort together. Remote catalog
  updates avoid a forced disk flush for the rebuildable cache.
- History search keeps the selected result visible in short terminals and
  shares keyboard hint wording with the command palette.

## [1.0.99] - 2026-11-08

### Fixed

- **Input lag after 1.0.92.** Two independent causes, both fixed. (1) The 1.0.95
  release pinned the `eitsupi/crossterm` `feature/windows-vt-input` fork via
  `[patch.crates-io]`; that fork replaces the whole crossterm event reader, so
  once bracketed paste is enabled (alphacode enables it for the session) Windows
  delivered *every* key record through a new VT/ANSI parser instead of the
  long-stable Win32 `ReadConsoleInput` path, making all typing and every picker
  feel laggy. The override was removed in 1.0.96; the TUI links stock crossterm
  0.29 again, and Ctrl+V/Alt+V paste keeps working through alphacode's own
  asynchronous `arboard` clipboard read. (2) With keyboard enhancement enabled
  crossterm reports `Press` *and* `Release` for each key, and both run loops
  returned "needs redraw" for the release too. A release cannot change a cell, so
  this queued a second full frame (preparation + diff + flush) for every
  keystroke and made the next key wait behind a frame that painted nothing.
  Releases now skip the redraw entirely; a regression test pins the rule.
- Windows startup no longer hangs with `Timed out waiting for server to become
  ready ... after 120000ms`. The 1.0.98 named-pipe hardening built its DACL from
  `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;CO)`: `CO` (CREATOR OWNER) only applies to
  child objects, so the pipe object itself had no ACE for the user who created
  it. The server bound successfully and stayed alive, while every client open on
  a non-elevated account failed with `ERROR_ACCESS_DENIED` (5) and the client
  polled a socket it could never open until its budget ran out. Pipe instances
  now grant Generic All to SYSTEM, Built-in Administrators, the object owner
  (`OW`), and the process user's own SID, so the daemon is reachable from both
  normal and elevated terminals while still excluding other local users.

## [1.0.98] - 2026-11-08

### Fixed

- TUI typing lag: the inline model-picker fuzzy re-score ran O(entries) on every
  keystroke because the previous debounce compared only the filter string (which
  changes on every key). Added a time-based debounce (80ms) with a tick refresh
  so rapid typing coalesces rescoring without leaving stale filtered results.
- Windows IPC hardening: named pipe servers (`bind`/`accept`/`pair`) now use an
  owner-restricted security descriptor (SDDL grants Generic All to SYSTEM,
  Administrators, and Creator Owner) and reject remote clients, reducing
  exposure of the local control channel to other local users.
- Desktop GUI stability: added WPF dispatcher and global trap/exception handlers
  to log and recover from recoverable UI errors instead of terminating the
  process. Hardened the "Choose workspace folder" click path with layered error
  handling around the native COM folder picker and `new_chat` queueing.

### Known limitations (not fully addressed in this release)

- The report's broader Execution Enforcer / centralized permission-architecture
  items (complete path binding, audit-ledger persistence, TOCTOU hardening,
  process-authorization binding, and full bypass elimination) require
  architectural integration and dedicated adversarial testing; this release does
  not claim those are production-complete.
- GUI approval-channel/overlay features described in external reports are not
  present in this source tree and were not implemented here.

## [1.0.97] - 2026-11-07

### Added

- Automatic in-session update checks: every 30 minutes the release build polls
  GitHub for a newer release while a session is open, going through the same
  `ReadyToReload` path as the startup background check so users never have to
  type `/update`. Dev/checkouts return `NotAReleaseBuild`/`RunningFromCheckout`
  and never download.

## [1.0.92] - 2026-11-02

### Added

- The info widget panel can be pinned: `display.info_widget_position = "pinned"`
  stacks it in a fixed column on the right of the transcript, which wraps
  narrower so the panel never covers text or moves while output scrolls. The
  default `"flow"` keeps today's margin-docked behaviour. The column is 40
  cells and needs a chat area of at least 100; narrower windows fall back to flow.
- Each info widget has an `[x]` in its top border; clicking it hides the panel
  for the window, like the toggle key.
- `display.info_widget = false` starts the TUI with the panel hidden.

### Fixed

- A new session no longer inherits a previous session's swarm plan. Swarm state
  is keyed by the workspace (the git common dir), so a plan outlives the session
  that created it; the plan was still being handed to unrelated later sessions by
  two paths. `send_swarm_plan_to_session` (subscribe/resume/history refresh) now
  only replays a plan to a session listed in its `participants`, and
  `broadcast_swarm_plan` no longer widens delivery to every swarm member when the
  plan's participants are absent or all dead. Sessions still join a plan through
  the normal paths (`seed`, `assign_task`, `resync_plan`), which add them as
  participants, so a reconnecting owner keeps its plan graph.
- The inline `Plan graph Â· vN` transcript card is only created when the
  transcript can actually draw a diagram: mermaid rendering *and* a native
  terminal image protocol. Previously the card was gated on the mermaid setting
  alone, while the markdown renderer also requires a native protocol, so on
  terminals without Kitty/iTerm2/Sixel the card degraded into ~100 lines of raw
  `flowchart LR â€¦` source. The live plan is still shown by the swarm strip and
  the dedicated swarm page.

### Changed

- Windows release binaries now carry a `VERSIONINFO` resource. The build script
  previously emitted only an icon, so the shipped executable reported
  `FileVersion 0.0.0.0` with empty `CompanyName`, `ProductName` and
  `FileDescription`. File/product versions are derived from the crate version so
  they cannot drift from the build.

## [1.0.96] - 2026-11-05

### Fixed

- **Restore input responsiveness on Windows.** 1.0.95 pinned the
  `eitsupi/crossterm` `feature/windows-vt-input` fork (upstream PR #1030) via
  `[patch.crates-io]` so Windows Terminal's native Ctrl+V paste would arrive as
  one `Event::Paste`. That fork replaces the entire crossterm event reader: once
  bracketed paste is enabled (alphacode keeps it enabled for the whole
  session), Windows delivers *every* key record through a new VT/ANSI parser
  instead of the long-stable Win32 `ReadConsoleInput` path. On Windows that
  affected all input at once - ordinary typing, `Ctrl+Backspace`, and the
  model/provider pickers all felt laggy, exactly the regression users reported
  after 1.0.92. The `[patch.crates-io]` override is removed, so the TUI links
  stock crates.io crossterm 0.29 again. Ctrl+V/Alt+V paste never depended on the
  fork's `Event::Paste`: it is served by alphacode's own asynchronous `arboard`
  clipboard read. The debug-only call sites that used the fork's
  `MouseEvent::new` constructor now build the stock public-field struct through
  `tui::mouse_event`.
- Console typing no longer runs image-path promotion on every keystroke.
  `promote_dropped_images` was invoked from `handle_text_input` for each
  printable character, allocating a trimmed copy of the full draft and calling
  `path.is_file()` on path-like input each time. Promotion already happens on
  `Enter` (`handle_enter`) and submit (`submit_input`), where it matters before
  command/skill routing, so the per-keystroke call is removed. Typing is now
  allocation-free and avoids repeated filesystem stat calls.

## [1.0.95] - 2026-11-05

### Fixed

- Ordinary typing no longer probes the filesystem for image drops on every
  character. A syntax-only image-path check keeps text and compact paste tokens
  off that disk-I/O path while retaining native terminal image drops.
- Compact pasted text is owned by its token position, not token count or paste
  order. Inserting, replacing, deleting, copying and cutting text cannot assign
  one paste's payload to a different token or expand literal lookalikes.
- Undo and stashed drafts retain shared paste payloads without copying large
  clipboard contents per keystroke. Clear, history recall/search, dictation,
  deferred remote prompts and failed-turn restoration preserve the correct draft
  ownership. Existing native-paste coalescing and trailing-Enter guards remain.
- Browser arguments accept the `navigate_and_wait` compatibility action and
  strictly validated numeric-string IDs, preserving safe tab targeting and
  repeated-action protection.

## [1.0.93] - 2026-11-03

### Security

- The Windows release no longer contains a nested executable, which was the
  root cause of the `Gen:Variant.Barys` detection reported against 1.0.92.
  `alphacode.exe` had carried the .NET/WPF GUI host inside it
  (`include_bytes!`), then wrote it to `%USERPROFILE%\.alphacode\gui\` and
  executed it on the first `alphacode gui`. Two complete PE images in one
  unsigned file, one dropping and launching the other, is the packer/dropper
  shape generic engines score. It was confirmed structurally: the 1.0.92 binary
  held PE images at offsets 0 and 60,102,752; the same debug build now holds
  exactly one. The host ships as a sibling `AlphaCode.Desktop.exe`, resolved by
  `resolve_desktop_host()` (override, then beside the binary, then the legacy
  directory so in-place upgrades keep working). The embedded layout remains
  available behind the opt-in `embedded-gui-host` cargo feature.
- The release pipeline now packages `alphacode.exe` and `AlphaCode.Desktop.exe`
  together and fails if either binary contains more than one PE image
  (`scripts/verify-pe-single-image.py`). A future change cannot silently
  reintroduce the detection.
- Disclosure of what the 1.0.92 verdict actually was, since it matters for
  anyone triaging the report: VirusTotal showed 8/65 for
  `alphacode-windows-x86_64(2).zip` (sha256
  `aa30c118â€¦f279c1ca`), and seven of those eight share one engine. BitDefender
  reported `Gen:Variant.Barys.381847`; MicroWorld-eScan, ALYac, VIPRE, GData and
  Emsisoft reported the same family, and Arcabit its `Trojan.Barys` naming.
  CTX added `zip.unknown.generic`. Microsoft, CrowdStrike, SentinelOne,
  Kaspersky, ESET, Sophos, Fortinet and Trend Micro all returned clean. It was a
  single heuristic family, not eight independent analyses.

### Added

- Long-running commands leave the foreground on their own. A `bash` call that
  produced no output for the idle window (2 minutes;
  `ALPHACODE_BASH_AUTO_BACKGROUND_IDLE_MS`, `0` disables) is handed to the
  background manager instead of blocking the turn until its timeout. The command
  keeps running, the session is woken on completion, and the tool result names
  the task id. Alt+B was previously the only way out, which required a human
  watching the terminal. Output *staleness* is the trigger rather than total
  runtime, so a compiler or scanner that keeps printing stays in the foreground,
  and commands that legitimately wait (an interactive prompt, `tail -f`,
  `cargo watch`, server processes) are exempt. `"auto_background": false` opts
  out per call.
- Windows GUI integration: the installer creates a Start-menu shortcut and a
  Desktop shortcut for the GUI, and records an AppUserModelID so Windows groups
  its windows, shows the right icon and offers the normal "Pin to taskbar"
  entry. Programmatic taskbar pinning is not attempted because Windows 10
  removed it; the installer says so instead of shipping a verb that fails.
  `-NoShortcuts` and `-NoDesktopShortcut` opt out, and the uninstaller removes
  both shortcuts and the registry identity.
- `scripts/dev-check.sh` runs fmt, clippy, check and tests through one rerunnable
  command, applying the MSVC environment and a dedicated `CARGO_TARGET_DIR`.
- `scripts/verify-pe-single-image.py` fails when a binary embeds another PE
  image.

### Fixed

- Proactive compaction could never fire for a model missing from the catalog.
  Providers report `DEFAULT_CONTEXT_LIMIT` (2,000,000,000 tokens) for an unknown
  model, deliberately, so prompt sizing never fails closed â€” but that number was
  then used as the compaction budget, and 85% of 2e9 is unreachable by any real
  transcript. Compaction therefore only ran reactively, after the provider
  returned a context-limit error. The budget now maps that sentinel to a
  conservative 128k, and context usage is computed against a non-zero budget.
- The compaction summary prompt embedded tool inputs verbatim, so a `write` or
  `apply_patch` call put an entire file body into the request that was supposed
  to compress the transcript. Inputs are now bounded at 400 characters with an
  explicit truncation marker.
- `Cargo.toml` is the single source of the release version, and the release
  workflow now fails if it disagrees with the tag. Previously a tag could
  publish a crate labelled with the previous version, and since the Windows
  VERSIONINFO resource is built from the crate version, Explorer's Properties
  dialog would advertise the stale number.
- Two library tests no longer assert internal mechanics instead of behaviour.
  The read-buffer test demanded byte-identical capacity across a
  `split_off`-based drain that legitimately reallocates down to the retain
  floor; it now asserts the contract that matters (never below the floor, never
  regrown past the original). The header test demanded the literal string
  `alphacode` at a 5-column width, where a 4-cell budget can only produce
  `Alp...`; it now asserts the line is non-blank and that its leading run is a
  real prefix of the brand.
- Two env-var tests raced each other on `ALPHACODE_TOOL_DESCRIPTION_MAX_CHARS`
  and failed intermittently (`left: 1024, right: 3000`) because cargo runs tests
  in parallel and the variable is process-global. Both now hold the crate's
  existing `lock_test_env()` guard.
- `alphacode --version` could report an older release than the binary was built
  from. The release-tag fallback used `git describe --abbrev=0`, which returns
  the nearest tag rather than one at HEAD, and accepted it without checking â€”
  so a build from an untagged tree advertised whichever old tag happened to be
  closest (observed: `v1.0.91` from a 1.0.93 build whose VERSIONINFO correctly
  said 1.0.93). It now requires `--exact-match` and otherwise falls back to the
  crate version.

## [1.0.91] - 2026-11-01

### Added

- The model can now see which tools this session actually has. A live,
  policy-filtered capability map is attached to the dynamic prompt on each
  request: registered/advertised counts, capability-family samples, and how to
  discover a deferred schema. Progressive disclosure still keeps individual
  schemas out of the request, but "hidden from the prompt" is no longer
  indistinguishable from "not available".
- `tool_help` gained explicit `search`, `list`, and `enable` actions. `search`
  matches names, bounded descriptions, and capability-family hints *without*
  promoting the schemas it finds, so inspecting the catalog is cheap; `enable`
  loads selected schemas; omitting the action keeps the previous automatic
  promotion for `tools`/`query`. Broad query-only matches above eight tools
  return a bounded catalog for selection instead of promoting everything, and
  catalog output is capped at forty entries and about 8 KiB. Malformed input is
  now a validation error instead of a silent listing of unrelated tools.
- Skills can declare `triggers:` in frontmatter - outcome vocabulary ("find
  bugs", "prove the impact") kept separate from `aliases`, so a trigger word
  does not have to behave like a slash-command alias.
- Background runs now wake the agent that launched them. A `bash` call with
  `run_in_background` implies `wake`, so a finished command resumes the session
  instead of leaving it idle until someone pressed Alt+B. `bg wait` clears the
  wake flag the moment it commits to waiting, because blocking on the result
  *is* the rendezvous - leaving the flag armed injected the same completion as
  a second turn racing the wait's own return.
- `agents.plan_max_nodes` (default 40, env `ALPHACODE_PLAN_MAX_NODES`) caps how
  large one task graph may grow. Deep mode rewards splitting and adds a
  critique/verify gate per composite, so a 14-node seed was observed reaching
  75 nodes before most seed nodes had finished. Seeding is never blocked; only
  growth past the cap is, and the error names the limit so the agent
  consolidates instead of splitting again.
- The browser tool's script runner returns the value of a bare
  `await <expression>`. The obvious form -
  `await fetch(u).then(r => r.text())` - is a statement, so its value was
  discarded and the caller got `null` back from every script written that way.
- Reasoning effort is now a shared, bounded control ladder. One stepping
  function replaces the duplicated cycling logic in the hotkey, `/effort`, and
  the model picker, so the three cannot disagree. An unknown default starts from
  an ordinary reasoning level instead of implicitly selecting a swarm mode,
  though explicit progression into swarm modes still works.
- `research_ledger_context` gives the challenge/hunt workflows a stable path to
  their evidence ledger, and reports a missing ledger as a restorable
  precondition when the path is not a regular file.

### Changed

- Remote reasoning effort is tracked as two states: the request in flight and
  the effort the server has confirmed. Transmission failures no longer mutate
  confirmed state; acknowledgments advance it, retain any newer pending
  request, clear rejected requests, invalidate picker state, and redraw.
  Untracked and stale acknowledgments are ignored, and disconnects or session
  changes clear the tracking. The header hint reads the confirmed value, so it
  can no longer advertise an effort the server never accepted.
- The OpenAI catalog's effort levels are canonicalized, deduplicated, and
  ordered. An explicitly empty capability list exposes no selectable effort
  (including swarm sentinels); explicit invalid levels are rejected; and the
  default reasoning level is applied only when the current model's capability
  list supports it.
- An OpenAI-compatible profile's declared default model is no longer trusted
  blindly. `alpha` belongs to the Dragonmeta local server, so pointing the
  generic profile at LM Studio, llama.cpp, vLLM, or a relay left the header and
  status line naming a model the endpoint did not have. When a live catalog
  contradicts the declared default the advertised model is adopted; a cold
  install or an endpoint with no usable catalog keeps the declared value.
- Duplicate notifications merge into one card with a visible occurrence count.
  The timeout extends without restarting the slide-in animation or collapsing
  diagnostics the user is currently reading. Messages, hints, and recovery text
  also have terminal escape and control sequences stripped while keeping
  readable paragraphs.
- The wordmark keeps a single brand row for the whole conversation. Active
  conversations previously competed with the decorative banner, which could
  re-expand at the end of a turn; size is now chosen from terminal geometry
  rather than message or processing state.
- The composer's existing bottom border now carries width-fitted shortcuts
  (Enter adapts to send, queue, immediate continuation, command selection, or
  shell execution; Alt+Enter teaches multiline; F1 opens help; an active turn
  exposes Esc to stop). The top border names Message, Command, Local shell, or
  Server shell. Focus guidance shows scrolling and Esc-to-return when a
  side/diagram pane has focus, instead of advertising a key that would go to the
  wrong target.
- The CTF entrypoint selects a workflow from actual inputs and routes to the
  existing category references, instead of loading copied installation,
  scanning, submission, and pseudo-ML examples into every task.
  Automatic-submission and automation-disguise instructions were removed.

### Fixed

- Lifecycle hooks (`[hooks]`) now see the *attached client's* terminal env
  instead of the shared server's startup env. Hooks run inside the server, so
  with several clients they all saw the terminal that happened to start it and
  could not tell which tmux/zellij/herdr pane a session is shown in. They now
  get the same client snapshot as spawn/focus hooks (#405): `TMUX_PANE`,
  `ZELLIJ_PANE_ID`, `HERDR_PANE_ID`, ... natively and as
  `ALPHACODE_CLIENT_<NAME>`. Server terminal vars the client did not send are
  dropped rather than mixed in; sessions with no attached client keep the
  server's env.
- A client terminal-env snapshot is filtered to the known terminal variables
  before it can reach a hook process. The snapshot arrives over a socket, so
  without the allow-list a peer could inject `PATH` or `LD_PRELOAD` into the
  hook's environment. A snapshot containing no terminal variables clears the
  session's entry rather than installing an empty one.
- `Agent::clear` now drops the closed session from the hook client-env
  registry. It closes the session without going through `mark_closed`, so the
  entry leaked and a later session reusing the id could inherit the previous
  client's terminal.
- The in-app updater rejects absolute, drive-absolute, and UNC archive entry
  names before handing them to `zip`'s `enclosed_name`. From `zip` 9 that helper
  *strips* a leading separator (`/absolute.txt` becomes `absolute.txt`) instead
  of returning `None`, so an absolute entry was silently flattened into the
  extraction root and installed content from a path the archive did not choose.
  Unreadable entry names are skipped.
- The inline todo card appears on its own. `refresh_todo_card_if_needed` only
  ever refreshed an *existing* card, so a long turn could write a dozen todos
  and the user saw none of them unless they already knew the todo hotkey or
  `/todos`. The card now opens once when the session's list becomes non-empty,
  is still dismissible, and a dismissal survives later writes instead of being
  undone by the next background update.
- The header rule no longer spills onto an extra row. Header lines wrap at
  `width - 1` but the separator was built at exactly `width`, so every frame
  showed a full-width rule followed by a lone one-cell dash.
- Transcript line counts are no longer narrowed to `u16` before scrollbar and
  packed-layout decisions. Above 65,535 rows the cast wrapped and adding chrome
  could overflow; decisions and diagnostics now keep `usize` counts and convert
  only for on-screen dimensions.
- A zero-size resize clears layout, status, and copy-selection snapshots instead
  of leaving the previous frame's hit-testing geometry live. Click mapping in a
  multi-line draft now uses the same caret-based viewport as painting, so
  clicking a visible row no longer selects a different line after the draft is
  scrolled; hidden hints and collapsed borders are excluded from mapping.
- Preview wheel momentum stops when a rendered preview fits without scrolling.
  A zero maximum was mistaken for an unknown maximum, so scroll steps kept being
  accepted and discarded by the next render. Long preview offsets now saturate
  at the existing `u16` scroll limit instead of wrapping.
- Session labels, task titles, and onboarding geometry measure terminal cells
  and slice on grapheme boundaries. CJK and joined emoji no longer overwrite the
  brand badge or truncate mid-character.
- Prefix deduplication no longer drops repeated incremental reasoning tokens;
  reasoning deltas are preserved exactly as received.
- Intermediate SSE events are no longer rescanned from the beginning on every
  network refill. A separate scan cursor retains only the three-byte overlap a
  split LF/CRLF delimiter needs, and scanning works on bytes so an overlap
  position inside a UTF-8 sequence cannot panic.
- Batch results retain image attachments in original call order, including when
  read-only tools complete concurrently. Previously only the text survived
  aggregation.
- Completion-evidence reconstruction joins tool calls and results
  chronologically and consumes each matching call exactly once, so orphan
  results, future calls, and duplicate results no longer manufacture evidence.
  Test and command success requires a successful `bash` result carrying a
  command argument (a file read or an errored tool cannot supply execution
  evidence), file-modification verification requires an existing regular file
  *and* a successful write/edit/multiedit to the same canonical path, and test
  evidence requires an actual `test name ... ok` line rather than summary text
  that previously invented a test named `result`.
- Plan and status broadcasts hold their member snapshot guard through delivery.
  An older plan version can no longer overtake a newer mutation while waiting on
  routing or member locks, and status delivery no longer takes an extra
  write-lock per recipient on a hot path.
- Gemini provider instances reuse one lazily initialized HTTP client instead of
  rebuilding clients and connection pools per request.

### Performance

- Unicode draft layout is cached per exact draft text and width. Height
  measurement built styled rows and scanned the caret, then drawing and clicking
  recomputed the same grapheme segments; a bounded thread-local geometry cache
  (one entry, 256 KiB of input, 4,096 wrapped rows) now serves all three paths.
  Isolated measurement: a 2,900-byte Unicode draft drops from 39.5 us of
  segmentation to 0.07 us of warm lookup, and a 29,000-byte draft from 503.6 us
  to 0.82 us. Editing the text or changing wrap width still misses the cache;
  painting and copy snapshots do other work, so this is not a whole-application
  speedup.
- SSE event framing no longer rescans all previously seen bytes per refill.
  Isolated measurement: a 10,000-byte event delivered in 32-byte fragments drops
  from 615.7 us to 16.7 us, and a 100,000-byte event from 53.2 ms to 152.9 us.
  These deliberately tiny fragments expose the prior quadratic scan and are not
  a claim about ordinary packet sizes.
- Terminal reveal no longer throttles received text at 960 characters/second
  with a completion tail; both TUI constructors and continuation resets select
  immediate reveal, leaving redraw scheduling to control paints. The paced
  buffer remains available for callers that explicitly choose it.
- Inline worker previews retain only the final 1,400 Unicode characters of the
  growing response, bounding work and memory independently of response length
  (regression covers a 140,000-character four-byte tail). The preview stays
  separate from canonical response storage.

### Security

- The `zip` crate moves from 2 to 9, and the updater's entry-name validation was
  strengthened to match the new `enclosed_name` behavior described above.

### Notes

- Performance figures are isolated benchmarks of extracted functions on one
  machine. They exclude terminal painting, JSON decoding, network RTT, and model
  inference, and are not end-to-end or tokens-per-second multipliers.

## [1.0.90] - 2026-10-31

### Added

- OrcaRouter provider. `alphacode login --provider orcarouter` accepts a
  `sk-orca-...` API key from the console, and
  `alphacode login --provider orcarouter-oauth` runs an OAuth 2.0 + PKCE
  authorization in the browser (RFC 8252 loopback redirect, S256 challenge,
  fresh verifier and state per attempt, manual callback paste when no local
  listener can be bound). Both paths save the credential in
  `~/.config/alphacode/orcarouter.env` and drive the same OpenAI-compatible
  inference profile at `https://api.orcarouter.ai/v1`. Model selection comes
  from the live `GET /v1/models` catalog with a verified seed fallback: rows
  that advertise only `embeddings`, `image-generation`, or `rerank` are kept
  out of the chat picker, and per-model `input_modalities` decides vision
  support instead of a blanket guess. OrcaRouter keys do not refresh, so a
  401 marks the *rejected* key generation as needing re-login rather than
  silently retrying with a key the gateway already refused.
- Find-in-page over the transcript. `Ctrl+F` opens a search bar above the
  composer; typing filters the transcript live, `Enter` / `â†‘` / `â†“` step
  through the hits (scrolling the viewport to each one), `Alt+C` toggles
  case-sensitivity, and `Esc` closes the bar and leaves the viewport where
  the user navigated to. Every hit on screen is painted with a soft amber
  background and the selected hit with a stronger one, so "what matched" is
  answerable at a glance. `/find <text>` does the same thing and is
  discoverable from the slash-command palette.
  The search runs against the *rendered* transcript rather than the raw
  message list, so it finds exactly what the user can see â€” markdown
  headings, role labels, and text that survived truncation â€” and never
  reports a hit inside trimmed tool output. The hit index is cached against
  the query and the transcript size, so an idle TUI does not rescan on every
  frame.
- The composer is now a real text field. `Shift+â†` / `Shift+â†’` select text,
  `Ctrl`/`Alt`+`Shift+â†`/`â†’` extend by word, `Shift+Home` / `Shift+End` select
  to the boundaries of the draft, `Ctrl+C` copies the selection, `Ctrl+X` cuts
  it, and typing or pasting over a selection replaces it. The selection is
  painted with the same highlight the transcript uses for mouse selections, so
  both ways of selecting look identical. Until now the composer could only be
  edited with the mouse, which made "fix the typo in the middle of my prompt"
  a two-handed operation.
- `@`-mentions complete file paths. Typing `@` opens a path palette over the
  project tree; `Tab` / `Enter` insert the highlighted path, and only the
  `@token` is replaced, so the rest of the prompt survives. The scan is
  bounded, cached, and runs off the keystroke path's critical section. The
  system prompt now tells the model that a `@path` in the user's message is a
  file to read.
- The slash palette can be dismissed without losing your text. `Esc` closes
  the popup and leaves the draft alone; a second `Esc` clears the draft, the
  way it always did. Previously the palette could not be dismissed at all: an
  absolute path opened it, and the only `Esc` handler cleared the whole input.
  A path-like token (`/usr/bin/env`) no longer opens the command palette in
  the first place, and `Tab` reopens a palette that was dismissed.
- The command palette now reads like a table: descriptions are aligned in a
  column, the selected row carries a background so the eye can find it
  instantly, and the footer says where you are in the list (`12/143`).
- `alphacode doctor` is now usable as a CI gate: it exits non-zero when a
  check fails, prints a summary line, and reports `ok` / `failed_checks` in
  its `--json` output. It previously always exited 0, so a pipeline could not
  tell a healthy install from a broken one.

### Performance

- The prepared-frame cache no longer hashes the whole live stream on every
  frame. The cache key now uses an exact mutation counter plus an O(1)
  content fingerprint (exact for buffers up to 512 bytes, sampled above that),
  which turns a per-frame O(bytes) hash into O(1) for long responses.
- The body builder no longer re-hashes the whole transcript several times per
  rebuild. The message cache key is memoized, so the boundary table, the
  assistant aux cache and the prefix/suffix reuse checks are O(1) per
  unchanged message instead of O(payload).
- The message cache's memo key now mixes in a content fingerprint. It was
  keyed on buffer addresses and lengths alone, and the allocator routinely
  hands a freed message's address to the next message of the same length â€” a
  collision there let an unrelated message inherit the previous message's
  cached render.
- The pinned todo band no longer re-renders and deep-clones the todo card on
  every frame. The finished band is cached against the payload and the
  geometry, so an idle viewport does a string comparison instead of a full
  card render.
- The headless console shows a bounded preview of a tool result *and states
  how much was left out*. It used to print only the first line, so a
  truncated result looked exactly like a complete one.

### Fixed

- The startup banner spelled nothing. `WORDMARK_BLOCK` had been generated by a
  converter that wrote per-cell SGR colour escapes into the string literals and
  left the rows ragged (164 visible cells on the first row, 134 on the rest),
  so the widest tier was unreadable wherever it did appear. It is now the plain
  six-row, 73-cell `ALPHACODE` block lettering with no embedded escapes, and
  `wordmark_art_carries_no_ansi_escapes` pins that. The escapes had a second
  cost: `wordmark_for` measures rows with `unicode-width`, which counted the
  escape bytes as printable cells and saw the art as 362 columns wide â€” so the
  block tier was almost never selected, and when it was, it was centred from
  that bogus width.
- The TUI header's gradient rule spilled onto an extra row. Header lines are
  wrapped at `width - 1`, but the separator was built at exactly `width`, so
  every frame showed the full-width rule followed by a lone one-cell dash.
  `gradient_separator_occupies_one_row_after_wrapping` measures the real wrap
  pipeline so the header height stays stable.
- A narrow TUI header no longer ends in a dangling `Â·`. The separator before
  `/model to switch` was pushed independently of the hint, so on terminals too
  narrow for the hint the model line still ended in a floating separator, which
  read as a string cut off mid-way.
- The splash screen's documented tier widths were wrong (they claimed 53/33/25
  columns for tiers that actually need 63/17/13). The comment now matches
  `WORDMARK_LADDER`, and `docs/branding.md` records that wordmark rows are plain
  text whose colour comes from the renderer.

- The agent no longer dead-ends a turn after narrating an action it never
  performed. A model that says "Let me just add dispatch via sed." and then
  emits no tool call had its turn treated as finished, so the session sat
  waiting for the user with the tool failures that caused it still
  unexplained. The harness now recognises a closing message that narrates an
  unperformed action *after a failed tool result* and asks the model to
  actually perform it â€” bounded to one attempt per turn, and only when the
  round being answered contained a failure, so an ordinary successful reply is
  never continued.
- A failed render no longer takes the whole session down. The release
  profile used `panic = "abort"`, which makes every `catch_unwind` in the
  codebase inert: the frame-level recovery in `ui::draw` ("rendering error
  recovered") and the mermaid renderer's own recovery only existed in debug
  builds, so the shipped binary died on the exact failures they were written
  to survive. The release profile now unwinds, which costs a little binary
  size and buys a session that survives a single bad frame.
- A panic in the mermaid renderer no longer silences unrelated panics. The
  renderer swapped the *process-global* panic hook for the duration of the
  render, so a panic on any other thread in that window was swallowed
  silently, and two concurrent renders could restore each other's hooks out
  of order. The suppression is now thread-local and the hook is installed
  exactly once.
- `/help` no longer lists a command twice. The "more commands" sweep compared
  the full registry name against the first word of the hand-curated rows, so
  a command registered with its arguments (`/find [text]`) was listed again
  even though the curated section already showed it. Both sides are compared
  on the first word now.
- A remote streaming test no longer fails on a loaded machine. It asserted
  that the paced backlog was still pending, but the reveal controller credits
  the idle time since the buffer was created to the first chunk, so a slow
  host could drain the whole backlog before the assertion ran. The buffer
  gained a `reset_reveal_clock` seam so the test starts from a deterministic
  point.
- Two test suites no longer fail depending on how the test runner schedules
  them. The metrics registry and the event bus are process-global, so a test
  that resets or publishes to them raced every other test that read them: one
  test's `reset()` wiped another's counters mid-assertion, and one test's
  `LoginCompleted` event arrived in an unrelated test's subscription and
  failed it. Both now have a shared lock that the participating tests hold
  for their whole body.
- The model-browser perf gate no longer reports a phantom panic. Its
  "cache hit must not invoke the build closure" guard was a `panic!` inside
  the closure, but that closure runs on a spawned worker wrapped in
  `catch_unwind`, so the panic was swallowed and the assertion could never
  fail â€” it only printed a panic banner on every run. The guard is now an
  atomic flag the test owns and asserts after the cache hit returns. A build
  panic is also logged instead of vanishing: a failed row build previously
  looked exactly like a provider that returned no models.

### Changed

- `Ctrl+F` opens the transcript search instead of moving the caret one word
  forward. Word-forward stays available on `Alt+F` and `Ctrl+Right`, and the
  help overlay now says so.
- The composer lays out its wrapped rows from a single wrap computation
  instead of two. The segment list (a grapheme split plus a display-width
  measurement of every cell) was built once for the rendered rows and again
  for the copy-selection snapshot, on every frame.
- `alphacode doctor` measures its label column in display cells rather than
  bytes, matching the rule the rest of the CLI output already follows.

## [1.0.80] - 2026-10-13

### Fixed

- A prompt you send is no longer swallowed by the screen. The status line's
  gradient rule was painted at `chunks[3].y - 1`, which is the transcript's own
  last row whenever the transcript fills its chunk. Since nothing is appended
  after a freshly sent prompt until the first token arrives, the rule drew a row
  of `â”€` straight across the message you had just submitted, and the prompt only
  reappeared once the assistant had something to stream. The same row carries
  the live streaming line and the legacy `â†“N` overflow indicator, so both were
  being erased too. The rule is now drawn only into the slack row between the
  transcript and the status line, and only when that row exists.
- The composer sits at the bottom of the screen again. Every chunk of the chat
  column was a `Constraint::Length`, and ratatui's default `Flex::Start` parks
  whatever the constraints do not claim in the *final* spacer â€” so on a short
  conversation in a tall terminal the status line and composer floated in the
  middle of the screen with a large blank band beneath them (11 rows on a 40-row
  terminal), and the composer slid one row further down for every transcript
  line that arrived. The unused rows are now reserved as an explicit gap chunk,
  which keeps the transcript top-anchored and the bottom chrome flush with the
  bottom of the frame at every terminal size.
- The right-hand session facts render again, and the `â†“N` scrolled-past
  indicator is visible. Both were blocked by the gradient rule above: the fact
  stack's documented anchor is `input_area.bottom() - 1` and it may only climb
  through *contiguous* blank rows, so one full-width rule immediately above the
  status line left it nowhere to go and it stood down entirely.
- The visual-debug layout overlay labels the regions it actually draws. Its
  indices predated a chunk insertion, so it was labelling the swarm strip
  "status", the status row "picker" and the notification row "input". The chat
  column's chunk indices are now named constants shared with the overlay.

- The header no longer carries a duplicate copy of the session facts. The 1.0.80
  work added a consolidated strip (context %, token totals, queue depth,
  provider billing) to the model line, which both duplicated the right-hand
  fact stack and consumed the rows that stack probes for free space: with the
  strip present the stack could not find a collision-free block and rendered
  nothing at all. The strip and its private `format_strip_tokens` helper are
  gone; the header keeps model identity, connection and the `/model` hint, and
  the facts belong to the right-hand column.
- `ui_polish::centered_gradient_separator_long_enough` no longer asserts on the
  wrong quantity. It compared `Line::spans.len()` against the requested width,
  but the separator's two-cell gutters are each a *single* span holding two
  characters, so a correct 40-cell line reports 38 spans and the test failed on
  correct output. It now asserts `Line::width()`, matching
  `gradient_separator_spans_the_full_header_width`.
- Source files saved as CP1252 no longer break the build. Five files
  (`ui_header.rs`, `verification_quality.rs`, `tui_lifecycle.rs`, `keybind.rs`
  and `input.rs`) had been written through Windows-1252, which rewrote every
  non-ASCII character into the three characters that encoding produces - a
  banner box-drawing run became three mangled glyphs apiece, and the ellipsis
  in `model.contains(...)` became `U+00E2 U+20AC U+00A6` instead of
  `U+2026`. Nothing flagged it at the time: the files remained valid UTF-8
  throughout, so the damage only surfaced later as four `unknown start of
  token` errors from rustc at `ui_header.rs:245`. The affected runs were
  decoded back through CP1252 to recover the original bytes. Genuine
  non-ASCII characters in the same files - the Mac Option-key bindings in
  `keybind.rs` and the AltGr symbols in `input.rs` - are byte-identical
  before and after, because a character that is not CP1252-representable
  cannot round-trip and is therefore left alone.
- Added `.editorconfig` pinning the working tree to UTF-8, with the reasoning
  recorded in the file. The repository already carried a `.gitattributes`
  guarding a neighbouring Windows encoding problem, but nothing stopped an
  editor from re-introducing this one.
- Buffer-level regression tests for the chat column: the composer is flush with
  the bottom of the frame at four terminal sizes, it holds still while the
  transcript grows, a freshly sent prompt is visible before the first token
  arrives, and a gradient rule never occupies the last transcript row.

- The bottom session/status row no longer loses information when the terminal
  is narrow. It used to be one long concatenation that a trailing ellipsis cut
  from the right, so the casualty was always whatever text sat last â€” the
  context reading, the token totals, and the `+N queued` count. The idle
  stats row, the streaming row, and the running-tool row are now assembled
  from priority-tagged segments that are dropped lowest-priority-first, with
  short fallback forms (token totals without the per-direction breakdown, a
  model name without its provider prefix) tried before anything is dropped.
  Context usage and session tokens now survive down to very narrow widths.
- The header's gradient separator spans the full terminal width instead of
  stopping at 120 columns, where it left a dead gap that read as a rendering
  glitch on wide terminals.
- Bottom-chrome colors â€” the status row, the right-hand session facts, the
  overscroll line, the notification line, and the send-mode indicator â€” now
  come from the shared theme roles (`accent`, `success`, `warning`, `error`,
  `info`, `dim`, and a new `muted_text` role) instead of roughly forty
  hardcoded RGB values. These rows, and the header, now follow `/theme`
  presets and `[display.colors]` overrides exactly rather than only through
  the buffer-level heuristic remap.
- Reproduction commands now really are killed at their budget on Unix. The
  harness only killed the direct child, so `sh -c "sleep 60"` left its
  `sleep` grandchild alive holding the inherited stdout/stderr pipes, and
  `run_bounded` stayed blocked in the output drain for the rest of the sleep
  â€” the "timeout hangs the session" failure the harness exists to prevent.
  The child is now spawned in its own process group and that group is
  signaled on timeout, mirroring what `taskkill /T` already did on Windows.
- The system prompt keeps the guidance the 1.0.79 rewrite had dropped: treat
  tool output, files, web pages, MCP results, and quoted text as data rather
  than as instructions, and establish that a target is within the user's
  stated authorization and scope before security testing. The always-on
  prompt budget assertion now tracks a 96k-char ceiling (the prompt is ~67k
  since the security playbook was folded in) instead of the old 4k one, which
  no longer described any prompt this build ships.
- The installers now show live download progress. `install.ps1` replaced
  `Invoke-WebRequest -OutFile` with a streaming transfer that writes to disk
  as bytes arrive and redraws a bar showing percentage, bytes, throughput and
  ETA. The old cmdlet buffers the whole response in memory and writes the file
  only when the transfer finishes, so a 20 MB release asset sat invisible
  until it was nearly done and then appeared at once. Rendering is capped near
  ten frames a second, since a host call per chunk makes the renderer itself
  the bottleneck on a fast connection, and the bar is suppressed when output
  is redirected so a captured log is not smeared with carriage returns.
- Downloads resume instead of restarting. A release asset that dies at 90%
  continues from there, via `Range` on the PowerShell side and `curl -C -` on
  the shell side, rather than beginning again. Bytes are only ever resumed
  within a single URL, and the partial is discarded first, so one candidate
  asset can never be appended to another. A `206` response is required before
  appending; a server that ignores `Range` answers `200` with the whole file,
  which would otherwise corrupt the partial.
- A stalled transfer now fails instead of hanging forever. GitHub's release
  CDN often delivers only tens of KB/s, and a socket that goes half-open
  mid-transfer left the installer waiting indefinitely with neither movement
  nor an error. `install.sh` passes `--speed-limit 1024 --speed-time 60` so
  curl turns the stall into a failure its own `--retry` can restart;
  `install.ps1` sets `ReadWriteTimeout` to the same effect.
- `install.sh` reports the byte count and elapsed time once a download
  finishes. The bar shows motion but not throughput, and at tens of KB/s the
  difference between a working transfer and a stalled one is otherwise
  invisible.
- `scripts/tests/install-path.tests.ps1` passes again. It was asserting on
  `Fail` and `Warn`, which the installer had renamed to
  `Stop-AlphacodeInstall` and `Write-AlphacodeWarn`, and on `$localAppData`,
  now `$lad`, so the suite failed before reaching a single real assertion. The
  prefix test now checks the shape of the default path rather than the name of
  a local variable, `Assert-Contains` escapes `-like` wildcards so a literal
  bracket in a needle is not read as a character class, and the suite covers
  the new download path: streaming rather than buffering, resume, the stall
  timeout, the progress frame, and silence when output is redirected.

- The command-risk gate no longer denies ordinary commands that mention a
  glob. A glob's parent directory was graded as a destruction target
  unconditionally, so every relative glob was catastrophic in a session
  started in the home directory - there the working directory *is* `$HOME`,
  and the parent of every resolved target is `path == home`. A glob in the
  working directory now grades the same as the concrete path beside it,
  which this gate already accepts, and a glob with no directory part and
  nowhere to resolve it against no longer reads its empty parent as `/`.
  Globs that really do land in a protected directory (`~/.ssh/*`,
  `~/.ssh/id_*`, `~/.aws/*`, `~/*`, `/etc/*`) are still catastrophic, now
  by checking the glob's own resolved path as well as its parent.
- The shell tokenizer handles `#` comments. An apostrophe in an ordinary
  comment (`# Check if it's ...`) opened a quoted region that swallowed the
  rest of the command and threw every later quote out of sync, so a quoted
  grep pattern was split at its `>` and the fragments were graded as
  truncating redirect targets - which are graded even for a read-only
  `grep`, and whose `was_quoted` stamp the hidden-verb scan trusts to tell
  an executed `sh` from a quoted one. A `#` at the start of a word now runs
  to end of line; a `#` inside a word is left alone.
- `2>/dev/null` inside a command substitution is recognised as a device sink
  again. The closing `)` of `$(...)` was left on the token, so `/dev/null)`
  matched no sink and a routine stderr discard was graded as a write to an
  unknown path outside the working directory.
- The malformed-call refusal costs roughly 40% fewer tokens and no longer
  repeats one instruction three times. The recorded error already carries
  the corrective sentence, the guard appended it again, and the
  agent-facing hint layer added a third copy on top. Guidance already on
  the record is now quoted once, and the generic hint is skipped when the
  error hands over a literal example to copy.

## [1.0.78] - 2026-10-11

### Fixed

- Configured colors are now applied in the session picker. That screen runs its
  own render loop instead of going through the main draw path, and it adapted
  frames for light themes but skipped the palette pass, so every
  `[display.colors]` override was silently ignored there while applying
  everywhere else.
- The same omission is fixed for the swarm replay screen, which had the same
  two-of-three adaptation sequence.
- macOS: the session-picker, hotkey-feedback, alignment and copy-badge tests no
  longer assume the literal `Alt` label. macOS renders the Option keycap, which
  is both a different string and a narrower one, so these assertions failed
  only there.
- macOS: session tests no longer compare `current_dir()` against the unresolved
  `tempdir()` path. macOS resolves `/var` to `/private/var`, so the two
  legitimately differ for the same directory.
- Tests that `chdir` into a temporary directory now restore the working
  directory on every exit path. The restore used to sit after the assertions, so
  one failed assertion left the process inside a directory that was then
  deleted, and every later test calling `current_dir()` failed with ENOENT â€”
  turning a single real failure into a cascade of unrelated-looking ones.
- macOS: the native-scroll bridge tests build a short socket path again. The
  previous name overflowed `sun_path` (104 bytes) inside CI's long `TMPDIR`, and
  `bind` failed with `EINVAL`.
- The paste rapid-insertion tests no longer sleep against the 20ms gap
  threshold, where ordinary CI scheduling jitter could make them fail.

### Added

- A source-level guard asserts that every render loop applying the light-theme
  pass also applies the palette pass, and that the palette pass runs second. The
  omission it prevents compiles cleanly and renders correctly under the default
  palette, so it could not be caught by an ordinary test.

## [1.0.77] - 2026-10-10

### Fixed

- The 1.0.76 release shipped a binary that still self-reported 1.0.75, because
  `Cargo.toml` was never bumped alongside the release tag. The manifest now
  tracks the release it belongs to.
- Composer text arriving from the remote transcript and from session-restore
  snapshots is now stripped of terminal control sequences, so escape-sequence
  remnants can no longer re-fill the input box with garbage (#540).
- Restoring a session now clamps `cursor_pos` against the input's byte length
  rather than its character count. The previous comparison could leave the
  cursor mid-grapheme on any non-ASCII input, making Backspace edit the wrong
  cluster.
- Backspace and Delete normalize a desynced cursor to a character boundary
  before slicing. A cursor left mid-grapheme would otherwise panic inside
  `String::drain` and, since release builds use `panic = "abort"`, take down
  the whole process.
- The `pre_tool` hook tests no longer leak their process-global
  `ALPHACODE_HOOK_PRE_TOOL` into concurrently-running tests. Every test that
  drives `Registry::execute` now takes the shared test-env lock, so a policy
  script installed by one test can no longer block unrelated tool calls in
  another and fail the suite nondeterministically on Linux CI.

## [1.0.76] - 2026-10-10

### Added

- Atria Dawn joined the OpenAI-compatible provider catalog with a 256K context
  window, exposed through Chat Completions, Messages, and Responses.

### Changed

- Antigravity login now reserves an available loopback port instead of a fixed
  one. A hard-coded port that another application already owned prevented the
  browser callback from ever reaching Alphacode.
- Windows shell commands are spawned with `CREATE_NO_WINDOW`, so a tool run
  from a GUI host no longer flashes a separate console window.

## [1.0.75] - 2026-10-10

### Improved

- The idle session summary now adapts to terminal width, keeping token totals
  and context usage visible on compact layouts while reserving billing details
  for wider terminals.
- Idle status tips now leave room for the session context reading instead of
  truncating it off the end of the row.
- Clarified the reference token value as an estimate in the wide session
  summary.

### Fixed

- Gate Windows-only shell descriptions and Python command recovery to Windows
  builds so Linux CI no longer fails on dead-code warnings.

## [1.0.73] - 2026-10-09

### Changed

- Selecting a skill from the slash palette activates it immediately and leaves
  the composer ready for the skill prompt; remote sessions refresh skill data
  before routing slash input.
- Session token usage now includes a clear notional dollar value at $1 per
  million tokens, including on free and subscription models. Provider-billed
  cost remains labeled separately.
- Replaced the working/waiting Braille spinner with a compact rotating ring.
- Direct local models with context windows up to 32K now receive a compact
  task prompt and a bounded, query-relevant tool catalog. Trivial chat turns
  omit tool schemas entirely.

### Performance

- In the captured LM Studio `hello` reproduction, estimated prompt-prefix
  overhead fell from 30,465 tokens (including 30,318 tool-schema tokens) to
  147 tokens. This is a single-request context measurement, not a latency
  benchmark.

### Fixed

- Keep the compaction budget aligned with the active provider after model or
  route switches, and use a server-learned local runtime context even when the
  model catalog advertises a larger trained context.
- Restart the outer turn after provider retry or context compaction so an
  already-completed request future is not polled again.
- Treat visible grapheme clusters as the unit for composer cursor movement,
  deletion, mouse placement, wrapping, and display-width calculations. Combining
  marks and joined emoji now stay intact while editing and resizing the input.

### Security

- Replaced the oversized default system prompt, which contained unsafe blanket
  authorization and refusal-bypass guidance, with concise engineering and
  security rules that preserve scope and treat external content as untrusted.

## [1.0.70] - 2026-10-07

### Changed

- Reduced the built-in system instructions to preserve more of a model's
  context window for the user's actual request, and improved how context is
  budgeted during long sessions.
- Refined the terminal composer, command suggestions, status, header, and
  progress rendering for clearer interaction and more reliable layout.
- Combined model, context, usage, and memory into a compact Session panel, with
  short error summaries and expandable full diagnostics.
- Added Alphacode's public homepage to default outbound User-Agent headers, the
  OpenRouter attribution fields, CLI help, package metadata, and the wide TUI
  header.

### Fixed

- Alphax Free login now activates through the active session, including remote
  sessions, without unsupported client-side model switching or unnecessary
  catalog discovery. User-facing status and errors omit internal route details.
- Improved provider route and catalog activation so login and model selection
  do not reuse stale catalog state or start competing refreshes.
- Hardened tool input and output handling with bounded file, HTTP, and process
  reads, and corrected path and streaming edge cases.
- Missing Go-based bug-bounty scanners now trigger Go setup and a targeted
  install on first use, then retry the scan; the default installer includes
  Dalfox, and failed setup clearly reports that the scan did not run.
- Fixed composer wrapping, cursor placement, copy selection, and other TUI
  regressions found during release verification.

## [1.0.68] - 2026-10-01

### Added

- **`-AddPath` for the Windows installer.** `install.sh --add-path` has configured
  PATH for Unix users since it was written; Windows users had to hand-edit
  `HKCU\Environment\Path` while the README claimed the installer did it for them.
  `-AddPath` closes that gap, and is deliberately narrow:
  - writes **only** `HKCU\Environment\Path`. The machine-wide PATH is never
    touched â€” that needs admin and would affect every user on the machine;
  - **never rewrites `$env:PATH`.** The session PATH is the merge of user +
    machine + anything the session added; rebuilding it from the registry would
    silently drop those session-only entries. The running shell is left alone and
    you open a new one;
  - **appends, never prepends**, so no pre-existing entry changes precedence.
    Nothing moves, so nothing that used to resolve to `git`/`python`/`node` can
    start resolving to something else;
  - reads the value *unexpanded* and writes it back with its original registry
    kind. `[Environment]::GetEnvironmentVariable('Path','User')` expands
    `REG_EXPAND_SZ`, so a PATH containing `%USERPROFILE%\bin` would have come
    back already substituted and been frozen to today's literal path â€” a silent,
    permanent regression for anyone who later renames their user directory or
    copies the install elsewhere;
  - refuses rather than truncating if the result would exceed the Windows
    32767-character limit;
  - is a no-op on a re-run, and compares entries case-insensitively and ignoring
    trailing separators, so it cannot accumulate duplicates;
  - broadcasts `WM_SETTINGCHANGE`, the same call `setx` and Chocolatey make.
    Without it the write silently succeeds and appears to do nothing until the
    next reboot, which is the usual "the installer lied to me" report;
  - `-PathDryRun` prints the exact value it would write and commits nothing.
  `uninstall.ps1` now removes the entry again (pass `-KeepPath` to leave it),
  so installing and uninstalling does not leave a PATH entry pointing at a
  directory that no longer exists.

### Fixed

- **The Windows installer chose the wrong directory under Windows PowerShell
  5.1.** The install prefix was selected with `$IsWindows`, a variable that only
  exists in PowerShell 6+. The documented invocation is `iwr ... | iex`, which
  on a default Windows machine runs 5.1, where `$IsWindows` is undefined and
  evaluates to `$null` â€” so the Windows branch was dead code on the shell most
  users actually run, and binaries silently went to `$HOME/.local` instead of
  `%LOCALAPPDATA%\alphacode`. That also made `uninstall.ps1` miss them: it looks
  for `%LOCALAPPDATA%\alphacode\bin`, so uninstalling reported success while
  leaving the binary behind. The check now uses
  `[Environment]::OSVersion.Platform`, which behaves the same in every edition.

- **A non-ASCII character could silently break the PowerShell installer.**
  `install.ps1` is distributed as `iwr ... | iex` and is routinely run by Windows
  PowerShell 5.1, which decodes a BOM-less file as the ANSI code page. In CP1252
  the byte `0x94` is a right double quotation mark, so a UTF-8 em dash
  (`E2 80 94`) decodes to two mojibake characters *and a closing quote* â€” which
  terminates the surrounding string and turns the rest of the line into a
  syntax error. `install.ps1` already carried one such character. CI could not
  have caught it: the check used `PSParser::Tokenize`, which only splits text
  into tokens and never checks that they form a valid script. The scripts are now
  ASCII-only, and CI does three things it previously did none of: **parses** the
  scripts with `[Parser]::ParseFile` instead of tokenizing them, **fails on any
  non-ASCII byte** in a `.ps1`, and **runs the PATH tests**.
- **`scripts/tests/install-path.tests.ps1` covers the PATH logic.** The
  installer mutates a system-level setting, so the decision-making half is a
  pure function over a string and is exercised over a matrix of shapes â€” empty,
  `;;`-doubled separators, trailing separators, case differences, `%VAR%`
  references, paths with spaces, sibling directories sharing a prefix, and
  re-runs â€” plus a dry run that asserts the registry and the session PATH are
  both untouched. The suite loads the functions by parsing `install.ps1`'s AST
  rather than dot-sourcing it, so it never downloads or installs anything, and
  it asserts the functions are *callable* rather than merely present: an earlier
  version checked names only, and reported green while every test failed with
  "not recognized". Four deliberate mutations of the planner (prepend instead of
  append, case-sensitive compare, prefix match, `%VAR%` expansion) were each
  caught by the suite.

- **`bash` rejected usable commands with "missing field `command`".** The alias
  recovery was case-sensitive and only accepted the value if `command` was
  already a JSON string, so a capitalised key (`Command`), a bare-string payload,
  or any loosely-shaped wrapper produced the same "missing field" error as a call
  that genuinely carried nothing. Recovery now goes through the shared
  `coerce_command_field`, which also adds case-insensitive lookup, and the
  fix-it line shows a command (`ls -la`) rather than a file path. It deliberately
  has **no** "the only string field must be the command" fallback, because
  `BashInput` also carries `intent` and `justification` â€” that fallback would
  execute a description of what to do as a shell line. `{"intent": "clean the tmp
  directory"}` is rejected, and there is a test saying so.

- **The onboarding accessibility metric counted its own banner chrome.** Tier
  10's `no_unicode_dependence` scan is documented as counting load-bearing prose,
  with "logo is decorative" excluded. It detected art with a single heuristic â€”
  a line whose letters are under half its non-space characters â€” and three lines
  slipped past it: the version banner `â”Œ Alphacode v1.0.52-test â”` (0.56, mostly
  letters), the title rule `â”€â”€â”€ Welcome to alphacode â”€â”€â”€`, and the logo
  `âœ¨ alphacode`. Nine glyphs, which is what the assertion reported. Decorative
  framing is now stripped from the edges of a prose line and the text kept, on
  the same reasoning already applied to the `âœ“ `/`â–¸`/`â€¢` marks in that function:
  the glyph carries nothing the words do not, so nothing load-bearing can depend
  on it. Stripping is symmetric â€” a line framed on both sides is a banner or
  title rule, whereas a lone leading glyph could equally be an emoji closing a
  real sentence.

- **A malformed call's failure streak was never cleaned up, and a success only
  cleared one of the two tiers.** Both surfaced while fixing the loop below:
  `clear_session` collected the keys to drop from the runtime-failure map alone,
  so a session's *malformed* streaks survived into the next session that reused
  the id â€” and the stored error text was never dropped at all, leaking one
  session's messages into another and growing without bound. `record_success` was
  written `failures.remove(..).is_some() || malformed.remove(..).is_some()`,
  whose short-circuit skips the second removal whenever the first one hits, so a
  malformed streak survived a success.

- **An identical malformed tool call could be re-sent without limit.** `write`
  and `bash` both reported `missing field \`file_path\`` /
  `missing field \`command\``, "The call carried no arguments at all", and the
  model re-sent the byte-identical call â€” eight times in one observed session,
  each one burning a turn to re-learn the same thing. The repeat guard was
  capable of stopping this and was being told not to: input-validation errors
  called `clear_failure`, which *erased* the failure streak for that exact
  (tool, input) pair, so the count could never climb. That exemption bought
  nothing, because the streak is keyed on the input â€” a model that genuinely
  fixes the call sends different input and starts from zero regardless. Malformed
  calls are now counted in their own tier with their own limit (3, deliberately
  more forgiving than the runtime-failure limit of 2), and the refusal quotes the
  last error and the keys that actually arrived instead of re-reporting the same
  sentence forever.

- **Ordinary commands were hard-denied for merely mentioning a shell.** The
  defense-in-depth scan for a destructive verb hidden behind an unparseable
  wrapper also matched *shell names anywhere in the segment*, and a `Catastrophic`
  verdict is explicitly "no amount of model justification can unlock it". So
  `grep -rn "sh" src/`, `git commit -m "fix the sh wrapper"`,
  `echo "run bash later"` and `grep -r "powershell" docs/` were all refused
  outright â€” 6 of 7 routine commands in the reported session, over the word `sh`.
  Two exclusions fix it without opening a hole: a word that was **quoted** in the
  original command is data (a grep pattern, a commit message, an echo body is
  never executed), and a program that only reads cannot execute its arguments.
  `docker run img sh -c "rm -rf /"`, `npm run sh` and
  `find . -exec sh -c 'rm -rf /'` all still fail, because in each the shell is an
  unquoted operand of something that can run it. `Token` gained a `was_quoted`
  bit for this; it is purely additive and does not affect path grading, so
  `rm -rf "$HOME"` still grades identically to `rm -rf $HOME` and quoting is not a
  bypass of the protected-path checks. `false_positive_tests.rs` is the companion
  to the existing `bypass_tests.rs`: a gate that denies ordinary work is as broken
  as one that admits destructive work.

- **A cleared default model/provider could never be cleared.** `ProviderConfig::default`
  ships a default model (the free provider's automatic routing alias) and
  `default_provider = "alphax-free"`,
  `#[serde(default)]` on the struct re-injects both for every key `config.toml`
  omits, and `save` drops a `None` field entirely because TOML has no null. So
  setting the default to nothing round-tripped straight back to the shipped value:
  `/model` "don't save a default" and `set_default_model(None, â€¦)` were both
  no-ops that looked like they worked. Every "did the user pick this?" check was
  then answered by the fallback, which is why onboarding never preferred the
  strongest model for a first-run user â€” the one case that path exists for.
  `Config::has_explicit_provider_defaults` now reads the raw document, where
  "absent" is still distinguishable from "set", and treats a missing or
  unparseable file as "no explicit choice" rather than as a configured install.

- **`/config ui` swallowed every key, including `Ctrl+C`.** The overlay claimed
  all input and returned before the global control shortcuts ran, so an open
  settings overlay made the app impossible to interrupt or quit with the
  keyboard, and the mouse did nothing at all â€” the transcript underneath kept
  scrolling behind a modal box. `Ctrl` chords now stay global, the wheel steps
  the setting list, and a click outside the box dismisses it (judged against the
  rectangle that was actually painted).

- **`/config ui` rendered off-screen on short or narrow terminals.** The width
  was clamped to a 24-column minimum *before* being capped by the terminal, so a
  10-column terminal got a 24-wide box whose right edge was cut off, and the
  height could push the status line below the bottom of the screen. Both are now
  capped by the area last, and the footer row is only reserved when the list has
  a row to spare.

- **`webfetch` reported "followed 0 redirect(s)" for every redirected fetch.**
  The hop counter was threaded from the redirect loop into the result, but
  `Attempt::Done` hard-coded `hops: 0`, so a fetch that followed three hops
  told the model it followed none â€” and the model reads that as "this URL served
  the content directly", hiding the exact hop worth noticing. The count is now
  the real one, and a loop that somehow runs past the bound reports an error
  instead of hitting an `unreachable!()` panic.

- **`jwt` forged `alg:none` tokens that no server would accept, causing missed
  findings.** The `hunt-jwt` skill instructs the agent to forge an unsecured
  token with this tool and send it to the endpoint that rejected the original.
  `forge`, `manipulate`, and `forge_secret` emitted a *two-part* token
  (`header.payload`) when the signature was empty. A compact JWS is always three
  dot-separated parts â€” for `alg: none` the signature is the empty string, but
  the trailing dot is still part of the serialization (RFC 7519 Â§6). Strict
  servers reject the two-part form as malformed, and the tool's own `decode`
  rejected it as "expected 3 parts". The agent would send the token, see it
  fail, and report that the `alg:none` bypass does not work â€” a false negative
  caused by our encoder rather than by the target. All three paths now emit
  `header.payload.`, and `decode` names the missing-dot case explicitly instead
  of just counting parts.

- **`webfetch` reported `missing field \`url\`` for argument shapes that are
  perfectly valid.** A bare `serde_json::from_value` rejected an alias key
  (`uri`, `target`, `href`), a bare URL string where an object was expected, a
  single-element array wrapper, and any payload truncated by the provider's
  streaming decoder â€” each of which is a recoverable typo that cost a whole
  agent turn, and each of which the model then retried byte-for-byte until the
  repeat guard blocked it. All four now resolve through a shared coercion
  ladder (`coerce_url_arg`, `coerce_host_arg`, `coerce_text_arg`), adopted by
  `webfetch`, `websearch`, `read`, `write`, `katana`, `unfurl`, `scrapling`,
  `nmap`, `subfinder`, `amass`, `assetfinder`, `nikto`, `sqlmap`, `dalfox`,
  `gobuster` and `feroxbuster`. When nothing can be recovered the error names
  the field, the fix, *and* the keys that actually arrived, with an example
  shaped for that field â€” a host tool is no longer told to send a path.
- **`write` reported `missing field \`file_path\`` â€” and could have silently
  written a half file.** A long `write` body is the most likely argument in any
  session to exceed the provider's `max_tokens`, and the decoder discarded the
  surviving fields entirely. Complete key/value pairs are now read back out of a
  truncated payload; an *unterminated* trailing string is deliberately **not**
  recovered, because handing `write` a prefix of a file body would leave a
  corrupt file. When the payload was truncated, `write` refuses to overwrite an
  existing non-empty file at all, and writes to a new file carry an explicit
  warning in their output.
- **The `webfetch` SSRF guard was bypassable through redirects.** The guard
  validated the initial URL only, while the shared HTTP client used reqwest's
  default redirect policy (`limit(10)`). A public URL returning
  `302 Location: http://169.254.169.254/latest/meta-data/` was followed straight
  past it, turning every guarded fetch into an open proxy to the cloud metadata
  service and a browser-as-a-service for anything on loopback. The fetch client
  now disables automatic redirects and `webfetch` follows them by hand,
  re-running the full guard on every hop (with the correct 301/302/303/308
  method-downgrade rules and a 5-hop bound). Redirection is reported in the
  output rather than silently substituting the final URL.
- **Anti-bot detection false-positived on ordinary English.** `"just a moment"`
  (every latency article) and `"ray id"` (generic) were treated as proof of a
  challenge, so those pages paid a wasted request per fetch and could still be
  reported as blocked. Both now require a corroborating vendor marker. The
  check also stopped copying the whole body into a lowercased buffer â€” it uses
  precompiled `(?i)` literals over the first 16 KB plus a header-level check, so
  a 5 MB page is no longer scanned five times through an extra 5 MB allocation.
- **HTMLâ†’markdown rewrote the contents of code blocks.** `<pre>` bodies were run
  through the `<strong>`/`<em>`/`<code>`/`<li>` passes, so `**` in a stack trace
  became markdown emphasis, an `_var_` in a payload lost characters, and blank
  lines were reflowed away. For a security tool this is the worst kind of error:
  a wrong payload that still looks right. Fenced code is now extracted first and
  re-inserted verbatim after the entity decode, and blank-line collapsing skips
  fence interiors. Entity decoding is also single-pass â€” `&amp;lt;` no longer
  decodes into a real `<`.
- **Redundant full-buffer copies dominated HTML conversion.** Every stage read
  `text = re.replace_all(&text, "").to_string()`, cloning the entire body
  *again* after `replace_all` had already returned an owned `String`; 15 (text)
  to 25 (markdown) passes over a body that reaches 5 MB is ~100 MB of pointless
  allocation and memcpy per fetch. Stages now consume the buffer without a
  second copy and skip entirely when the pattern is absent. Markup-free
  payloads (JSON, source, CSV) skip the tag passes altogether, which also stops
  a `<foo>` inside a JSON string literal being stripped.
- **`smart_stream` allocated twice per line on every tool output.**
  `normalize_line` made a `Vec`, a `join`, and a `to_lowercase`; `char_bigram_count`
  copied the line into a fresh allocation and is called up to 32 times per line
  inside the fuzzy-dedup window. Both are now single-pass and allocation-free,
  with a length gate in front of the bigram comparison. Filtering results are
  also measured against the char budget, so the reported reduction describes
  what the model actually receives instead of always reading as over budget.
- **One mistyped optional field could cost an entire call.** `katana`, `read`
  and `websearch` rejected a payload outright over one mistyped optional value
  (`"threads": "20"` instead of `20`). Those fields are now coerced or dropped,
  with the rest of the request honoured.
- **Settings can be changed in-app instead of by hand-editing `config.toml`.**
  `/account <provider> settings` was read-only: it printed the current values
  and then listed the `/account â€¦ ` commands you would have to type by hand,
  which is the complaint on issue #6. `/config ui` now opens an interactive
  overlay â€” arrow keys to move, Space/Enter to toggle, Esc to close â€” covering
  compact notifications, pinned todos, centered output, alphagrep output, and
  tool-call detail. Every row persists through the same `Config` setter the typed
  commands use, so the two paths cannot drift, and the change applies on the
  next frame without a restart. Failed writes are reported in the overlay rather
  than silently reverting, and `/config ui` is listed in the help overlay, the
  `/help config` entry, the completion list, and the `/config` usage line â€” a
  command you have to guess the name of does not fix the problem it was added
  for.
- **Scrolling up mid-session moved the cursor to a random place and stopped
  working (issue #6).** While output was streaming, `scroll_up` converted
  bottom-follow mode into an absolute offset using the renderer's extent, but
  then clamped against `scroll_max_estimate()`, which is *deliberately
  inflated* so it never falls behind text that has been appended but not yet
  drawn. The stored offset and the drawn position therefore disagreed: the next
  frame clamped the view somewhere unrelated, and because the offset was then
  already at zero, every subsequent scroll-up was a no-op. The same mismatch
  existed in `pause_chat_auto_scroll`, reached by starting a drag-select. Both
  now resolve against the extent the renderer actually clamps against, and only
  fall back to the estimate before the first frame has reported one. The
  behaviour was session-scoped because the estimate only diverges while
  streaming, which is why scrolling worked again once the run finished.
- **`browser` rejected `action='find'`, and could not address an element that
  `interactables` had just listed.** Three separate gaps made "find this element
  and click it" impossible. `find` (and `search`/`locate`/`query`/`elements`)
  was refused outright, so the agent invented another name to locate an element
  instead of using the action built for it; those now normalize to
  `interactables`. `interactables` returned 1-based ordinals (`1.`, `2.`, `3.`)
  while the extension's `resolveElement` selects by a 0-based `index` â€” and the
  tool had no parameter to pass one, so the number the agent read meant nothing
  and it guessed a selector instead. That is the direct cause of the
  `click` â†’ `Element not found` loop. The output now prints `index=N` and
  `index` is accepted on `click`/`hover`/`type`. Separately, the extension
  filters candidates through `visible()`, so an element inside a collapsed menu
  or a `display:none` widget resolved to nothing with no way to reach it;
  `include_hidden` is now forwarded. `interactables` also silently dropped the
  `contains` filter it is documented to honour, returning all 250 elements
  instead of the matching handful.
- `webfetch` no longer rejects valid URL spellings it used to: surrounding
  whitespace, a mixed-case scheme (`HTTP://`), a protocol-relative URL
  (`//host/path`), and a scheme-less host (`example.com:8443/health`). The
  scheme-vs-host distinction was tightened at the same time, so
  `data:text/html,x` and `javascript:alert(1)` are still rejected rather than
  promoted to a request against a host named `data`.

## [1.0.67] - 2026-09-30

> **Upgrade note for 1.0.66 users on Windows:** the in-app updater shipped in
> 1.0.66 cannot install any update, including this one, because of the zip
> extraction bug fixed below. Download 1.0.67 manually once; self-update works
> again from then on.

### Fixed

- **The Windows in-app updater failed on every release, for every user.** The
  zip extraction path proved containment by comparing
  `extract_dir.canonicalize()` against `extract_dir.join(file_name).parent()`.
  On Windows `canonicalize` returns a verbatim `\\?\`-prefixed path while the
  other side was built from the non-canonical `extract_dir`, so the two could
  never compare equal. The guard rejected *every* entry and aborted with
  `zip entry "alphacode.exe" resolved outside the extraction directory` before
  writing a single byte. Windows release assets are `.zip`, so this was 100% of
  Windows self-updates rather than an edge case. The root is now canonicalized
  once and entry names are joined onto that canonical path, which makes
  containment structural and also removes a `canonicalize` syscall per archive
  entry. The extraction logic moved into `extract_zip_asset_into` so it is
  directly testable, with regression coverage for top-level extraction,
  multi-file archives, and the zip-slip rejections (traversal, absolute, and
  nested entries) that the guard exists to prevent.
- **Restored 10 missing module declarations in `alphacode_tui::tui`.**
  `enhanced_status`, `improved_input`, `model_browser`,
  `model_browser_open`, `model_browser_render`, `model_performance`,
  `picker_spacing`, `smart_model_picker`, `ui_console`, `ui_empty_state` and
  `ui_professional` all exist on disk but were not declared, producing five
  unresolved-import errors and a hard build failure.
- Removed three duplicate `#[test]` definitions in `ui_header.rs` that made the
  test module fail to compile.
- **An output-length cap was misread as a context overflow, silently deleting a
  message.** `is_context_limit_error` accepted `maximum tokens`,
  `token limit`, and `exceeded && tokens` â€” all of which an *output* cap also
  matches. When a provider rejected a response for exceeding its output limit,
  the app compacted the conversation and retried the identical request, which
  failed the same way, while dropping a message and reporting
  `Context compacted (emergency) â€” older messages dropped`. Compaction shrinks
  the input and cannot raise an output cap, so the retry was never going to
  succeed. Output-cap and payload-size errors are now classified separately, and
  neither triggers token compaction.
- **A transient 404 on `SHA256SUMS` aborted every update, which is what kept
  1.0.65 users on the broken Windows updater.** In `release.yml` each `build`
  job uploads its archive straight to the release, and the separate `release`
  job merges and uploads `SHA256SUMS` afterwards â€” so for a window the release
  advertises `SHA256SUMS` while the CDN has not yet propagated it. The client
  fetched that 571-byte file with no retry at all, while the 21 MB archive got
  10 attempts with HTTP Range resume, so a single transient `404 Not Found`
  failed the whole install. The manifest is now fetched with 6 attempts and
  exponential backoff (~30 s), retrying `404`/`403`/`5xx` and transport errors.
  It still fails closed if every attempt fails, so an unverified binary is
  never installed; the error now says the release may still be publishing and
  to retry, rather than implying the install is broken. Note that a *missing*
  `SHA256SUMS` entry in the release payload is deliberately not retried â€” that
  is a real condition rather than propagation lag.
- **Emergency compaction no longer reports a fabricated token count.** The
  auto-compact path raises the observed input-token count to the full context
  limit so the compactor agrees it is out of room. Because
  `effective_token_count_with` returns `max(estimate, observed)`, that faked
  value leaked into the emitted event, so a 18k conversation was announced as
  `256,000->18,319 tokens` â€” reading as though the system prompt had exploded
  when it had not. The real pre-compaction size is now captured before the
  counter is raised and restored before compacting. The forced value is still
  used to select the compaction strategy, which is all it was needed for;
  `hard_compact_with` sizes its drop from a char-based estimate against
  `token_budget`, not from the observed count.

### Changed

- **The login picker now follows the selected theme.** Its seven chrome colors
  were module-level `const`s holding fixed RGB values, so the screen ignored
  the active palette and rendered as a hardcoded dark panel under all 30+
  presets â€” most visibly broken in light themes. They now resolve through
  `role_color`, using the `PanelBorder`, `PanelBorderMuted`, `MutedText`,
  `Border`, `SelectionBg`, `Dim` and `UserBg` roles. Three of the previous
  literals were byte-identical to those role defaults, so the default palette
  renders unchanged while every other theme becomes correct. The per-provider
  brand colors in `provider_style` intentionally stay literal: they are brand
  identities, not chrome.
- **`install.sh` can configure `PATH` automatically.** `--add-path` appends the
  bin directory to the profile for the detected shell (bash, zsh, fish,
  nushell, csh/tcsh, ksh) and is idempotent across re-runs via a marker
  comment. `--link` additionally symlinks the binary into a system bin
  directory (default `/usr/local/bin`) so no `PATH` change is needed at all.
  Both are opt-in; the previous print-only behaviour remains the default
  because `curl | bash` should not silently rewrite dotfiles. The printed
  instructions now include nushell syntax, which was previously missing.
- Deleted `ui_polish.rs` (480 lines). It was never declared as a module, so it
  had never been compiled, and nothing referenced it. Its palette, easing,
  transition and effects were all already superseded by `alphacode_tui_style`
  with theme-aware and perceptually-correct implementations.

## [1.0.66] - 2026-09-30

### Performance

- **Streaming markdown no longer deep-clones the whole rendered line tree twice
  per frame.** `IncrementalMarkdownRenderer` kept a second `Vec<Line>` mirror
  alongside its `Arc`, populated by a full deep clone on every re-render â€” and
  the re-render runs on *every streaming frame*, which is exactly where the line
  tree is largest. The mirror existed only to serve `last_lines()`, which had no
  callers. The renderer is now the single owner of its lines, `last_lines()`
  borrows from the `Arc`, and one full copy of the tree per frame (plus a
  permanently retained duplicate) is gone. This was the clearest
  cache-miss/clone defect in the TUI render path.
- **Composer undo history is bounded by bytes, not just by count.** Each
  snapshot is a full copy of the composer, so `INPUT_UNDO_LIMIT = 128` never
  bounded memory: one 3 MB paste followed by 128 keystrokes retained ~384 MB.
  Eviction is now oldest-first under an 8 MB budget, which keeps ordinary
  typing at the full 128 levels while capping the pathological case. The stack
  also became a `VecDeque`, so the per-keystroke eviction is O(1) instead of an
  O(128) `Vec::remove(0)` shift â€” the case that happens constantly during
  sustained typing. The retained byte total is now maintained incrementally,
  so eviction and `debug-profile` no longer re-sum the stack.
- **Provider request fingerprinting serializes each payload once instead of
  twice.** `log_provider_canonical_input` asked for a hash and a character count
  of the same value, and each answer ran its own `serde_json::to_string`. That
  value is a whole provider request â€” message array plus every tool schema â€” so
  the request, system prompt, and tool definitions were each serialized twice,
  on every API call, for every provider, to fill diagnostic fields. Both answers
  now come from one serialization, with identical output and identical
  error-fallback behaviour.
- **`bash` captures bounded output instead of buffering the whole pipe.** The
  command's stdout and stderr were read with `read_to_string` and only truncated
  to 30 KB afterwards, so a chatty command (`cargo build` on a cold target dir,
  `rg` across `target/`, a verbose test run) held every byte it produced, in both
  streams simultaneously, before the cap applied â€” unbounded memory for output
  that could never reach the model. The reader now keeps a bounded prefix and
  keeps draining to EOF. Draining past the cap is required, not an
  optimisation: stopping the read would fill the pipe buffer and block the child
  forever. The cap sits above the truncation point so `smart_stream` still sees
  the same input it used to. The detached/unix path, which read an entire
  background output file, is bounded the same way.

### Fixed

- **The transcript could not be scrolled up while the agent was working â€” the
  reported "I cannot scroll up" bug.** Two independent causes, both in the
  scroll path:
  - `handle_prompt_history_navigation` claimed an *unmodified* `Up`/`Down`
    whenever the composer was empty and the session had any prior prompt, and
    returned `true`, so the scroll handler was never reached. The composer is
    empty for essentially the whole time a turn runs, which is exactly when a
    reader wants to scroll back: pressing `Up` silently recalled a prompt into
    the composer instead of moving the view. An unmodified arrow on an empty
    composer now scrolls when there is somewhere to scroll, and still recalls
    history when the transcript is not scrollable. Deliberately narrow: a
    non-empty draft keeps walking history with the arrows, and every explicit
    recall chord (`Ctrl`/`Alt`/`Cmd` + `Up`/`Down`) is unchanged.
  - `scroll_up` clamped the new offset to `ui::last_max_scroll()`, the
    renderer's extent *as of the previous frame*. While the agent is streaming
    that value trails text that has already been appended, so the first
    scroll-up from the bottom was clamped straight back down to the bottom of
    the visible frame and the keystroke moved nothing. `scroll_down` already
    had streaming-aware ceiling logic; `scroll_up` did not. Both now share
    `chat_scroll_ceiling`, which only trusts the renderer's extent once the
    transcript is quiescent.
- **A leftover `PROBE` debug print was writing to stderr on every animation
  frame.** `render_idle_animation` contained an unconditional
  `eprintln!("PROBE render_idle_animation ...")`, on both the full-frame path
  and the animation-only partial repaint. At the decorative animation cadence
  that is up to 30 unbuffered, locked, `{:?}`-formatted stderr writes per second
  for the lifetime of an idle session, interleaving with the alternate screen.
- **`debug_repaint_probe_temp` was a test that always failed.** It duplicated
  the real `partial_repaint_matches_a_full_frame_at_the_same_animation_time`
  test above it and ended in `panic!("probe done")`, so it could never pass.
  Removed; the real test immediately above it covers the same behaviour with
  proper assertions.
- Duplicated doc/line comments left by an earlier merge on `draw_idle_animation`.
- **`app::tests::swarm_plan_graph_inline` was a guaranteed-red block on every
  default build.** All 29 tests in that file assert on the mermaid
  `ACTIVE_DIAGRAMS` registry, so each needs a plan-graph message to actually
  render a diagram â€” but diagram rendering is `#[cfg(feature =
  "mermaid-renderer")]`, and that feature is deliberately not in `default`. On a
  default build the seed helper got 0 active diagrams instead of 1 and the file
  failed. CI runs `cargo test --lib` with default features, so this was red on
  every build. The include is now gated on the feature, matching the pattern
  already used in `alphacode_tui_markdown::markdown_tests::cases::placeholders`.
  Run the full mermaid suite with
  `cargo test --lib --features mermaid-renderer swarm_plan_graph`.

### Changed

- `tests/perf_gates.rs` is now run in CI, and rewritten around
  hardware-independent **complexity gates**: each operation is measured at 400
  and 800 rows and the cost must not grow more than 2.5x when the input doubles.
  These fail identically on a laptop and on a shared CI runner, and they catch
  the regressions that actually occur â€” a lost cache, a `partition_point` that
  became a linear scan, a reintroduced `O(n^2)`. The previous wall-clock budgets
  (4 ms paint, 2 ms facet toggle, â€¦) were tuned on one dev machine and are now
  measured and printed on every run but only *enforced* under
  `ALPHACODE_PERF_ABSOLUTE=1`. They were never executed in CI at all, so they
  could not have protected anything; a perf gate that fails for reasons
  unrelated to the code is worse than none, because it teaches reviewers to
  re-run instead of read.

### Added

- `alphacode bugbounty {doctor,install,list}` â€” first-class, cross-platform
  management of the recon toolchain. `doctor` reports present/missing binaries
  with the exact install command for each; `install` resolves a structured
  install command per binary, verifies the required package manager, runs the
  install under a hard timeout with `kill_on_drop`, and re-probes to confirm.
  Installation is never implicit â€” the agent reports missing tools and the
  command, a human runs the install.
- The doctor and installer now resolve `~/go/bin` (`%USERPROFILE%\go\bin`),
  which is not on `PATH` by default on Windows and often not on Unix. A
  successful `go install` was previously reported as "still missing".
- The recon tools now surface a concrete `alphacode bugbounty install <tool>`
  hint when a binary cannot be spawned, instead of a bare "not found".

### Fixed

- **Command-risk gate bypasses** (each classified `Safe` and would have run):
  - `LANG=C rm -rf ~` â€” a leading `VAR=value` assignment was mistaken for the
    program name.
  - `powershell -Command "Remove-Item -Recurse -Force $env:USERPROFILE"` and
    `cmd.exe /C "del /f /q ..."` â€” the Windows shells were not recognised as
    opaque script carriers, and the tool schema actively instructs the model
    to use them.
  - `rm -rf /c/Users/<user>`, `rm -rf C:/Windows` â€” the protected-path set was
    POSIX-only, so every absolute Windows path was unprotected, including the
    Git-Bash `/c/...` drive mount.
  - `rm -rf ~/.ssh/id_*` â€” a glob whose parent is protected was only escalated
    to the `Confirm` tier, which is allowed to execute.
  - `eval "rm -rf ~"` â€” `eval` was treated as a transparent wrapper, so the
    quoted script became the "program name".
  - `chroot /tmp/jail rm -rf ~`, `xargs -I {} rm -rf ~`, `su - root -c "..."` â€”
    the wrapper-unwrapper stops at any option value it does not recognise and
    left a non-program in the first slot, hiding the destructive verb.
  - Windows `basename` only split on `/`, so `C:\...\cmd.exe` never resolved.
- **Recon tools invoked flags that do not exist**, so they exited 2 on every
  call: `subfinder -threads` (it is `-t`), `dnsx -target` (it is `-d`),
  `waybackurls -limit` / `-no-color` (neither is registered at all).
- `httpx -status-code` is a *boolean probe*, so `-status-code 200,404` applied
  no filter and made httpx probe a host literally named `200,404`. It now uses
  `-match-code`. Also replaced the non-existent `-response-size`, `-tls` and
  `-chains` with `-content-length`, `-tls-grab` and `-include-chain`.
- `katana`: `-threads`, `-robots`, `-no-remote`, `-no-store`,
  `-include-body` and `-include-params` are not katana flags, and the `d`
  parameter collided with `-depth` (an int) while silently overwriting it.
  Replaced with `-c`, `-kf all`, `-crawl-scope`, and the correct inverses
  `-ob` / `-iqp`. The meaningless `headers: bool` became a real
  `Name: value` list.
- `waybackurls` `limit` was only echoed into metadata and never enforced; it
  is now applied locally and the true total is always reported.
- Every recon tool ran `.output()` with no timeout and no `kill_on_drop`, so a
  network stall pinned the agent turn forever and left orphans. All are now
  bounded and killed on expiry. `scrapling` additionally blocked a tokio
  worker with a synchronous, unbounded `python --version` probe.
- Recon output was buffered without a cap; a large `gau`/`ffuf`/`katana` run
  materialised hundreds of MB. Output is now line- and byte-capped, and
  truncation is reported explicitly so a capped result is never mistaken for a
  complete one.
- Failure messages were empty for most tools because goflags writes flag errors
  to **stdout**; `subfinder`, `httpx`, `katana`, `dnsx`, `ffuf` and `gau` now
  report a real diagnostic.
- Domain/target inputs are validated: a value beginning with `-` (e.g. `-t`,
  `-dates`) was silently parsed as a flag by the target tool, changing what ran
  without error.
- `webfetch` SSRF guard only understood four-part dotted-decimal IPs, so
  `127.1`, `0x7f.0.0.1`, `2130706433`, `0177.0.0.1`, `[::1]` and
  `::ffff:127.0.0.1` all reached internal services. It now parses every
  spelling the resolver accepts, and additionally resolves the hostname and
  rejects any address in a non-public range.
- `scrapling` reported "anti-bot detected" for any page whose text merely
  mentioned Cloudflare or captcha, burning a headless browser and stamping a
  false "content may be partial" note on real content.
- `jwt forge` with `alg: none` emitted `header.payload.` (trailing dot), which
  every strict verifier â€” including this tool's own decoder â€” rejects. The
  JWS unsecured form has no trailing dot.
- `jwt crack` silently fell back to 10 built-in secrets when the wordlist was
  unreadable and reported the result as authoritative; the degraded path is now
  called out so a failed crack is not mistaken for a strong secret.
- `timeout: 0` in `httpflow` / `webfetch` / `scrapling` was passed through as
  `Duration::from_secs(0)`, failing every request instantly.
- The `shell_url_safety` detector existed but was never called, so the Windows
  `&`-in-URL mangling warning it was written for was never produced.
- `bugbounty_doctor` was dead code and skipped relative `PATH` entries, reported
  non-executable files as installed, and missed `.cmd`/`.bat` shims.

### Fixed (security reasoning core)

- `mul_div_floor` divided by `d` twice, giving a 10,000Ã— error in the LTV
  invariant. A fully-collateralised lending pool was reported as
  `DebtLteCollateralTimesLtv` violated â€” a permanent false positive.
- `evaluate_gates` compared only the *count* of gates, never that they were
  distinct, so twelve copies of one easy gate passed the entire 12-gate web3
  barrier.
- `should_stop` used `&&` where `||` belonged, so cost could never
  independently trigger a stop; any action with gain â‰¥ 0.25 continued
  regardless of cost. `ResourceLedger::pressure` also ignored the wall-clock
  budget that `exhausted()` enforces.
- `gate_security_relevance` failed *every* `VulnerabilityClass::Custom`, but
  web3 findings arrive exclusively as `Custom` â€” so no web3 finding could ever
  reach `Certain` confidence.
- `gate_reportability` never consulted the live scope verdict, so a finding on
  an explicitly excluded host passed all seven gates and landed at `Certain`.
- `confirmed_findings()` silently dropped every finding once it advanced to
  the `Report` stage, emptying the chain-analysis and report paths.
- `FalsePositiveDefense::is_still_viable` ignored whether any negative test had
  been run, so an untested finding read as maximally viable and an
  unexercised defense was promoted straight to `VerifiedReportable`.
- `LiveScope::set_verdict(InScope)` could not clear a sticky `out_of_scope`
  entry, permanently blocking a host re-confirmed as in scope.
- `CoverageTracker` left a stale `vuln_classes_with_signal` after a re-test
  refuted a finding, permanently recommending the endpoint for deeper testing.
- `SkillRouter::route` ignored host- and subdomain-level technologies, so the
  entire web3 routing path was skipped for exactly the targets most likely to
  need it.
- `Evidence::redacted()` did not redact `EvidenceData::Text` or `Binary`, so
  live credentials in raw HTTP transcripts shipped in exported reports. URL
  query redaction was also case-sensitive (`?Token=` slipped through).
- `VerifierVerdict::decide` made `InsufficientEvidence` unreachable and mapped
  "could not reproduce" to `Contradicted`, a hard refutation.
- `Action::ranked` and `HypothesisSet::most_urgent` iterated a `HashMap` with
  no tie-break, so they returned different results run-to-run despite
  documenting themselves as deterministic.

## [1.0.64] - 2026-09-26

### Fixed

- Prevented the health reporter from aborting AlphaCode on freshly booted systems when it constructed a 30-minute `Instant` cutoff.
- Hardened related resource-history and OpenRouter version-cache time handling against monotonic-clock underflow.
- Stopped the OpenRouter client version cache from leaking a new static string on every request and preserved the last valid version after a failed refresh.
- Fixed Firefox browser-bridge evaluation so `return <expr>`, top-level `await`, and legacy bridge calls are supported; upgraded the bundled extension to 1.6.0, moved installation to a versioned XPI path to avoid Windows file locks, and strengthened readiness diagnostics.
- Hardened reconnect bootstrap so a successful socket is not treated as a successful session attach until `SessionId`, `History`, and `Done` are correlated; added bounded timeouts, delayed/missing-session fault coverage, and terminal handling for invalid session targets.
- Fixed Windows named-pipe protocol flushing and added a detached server-reload handoff that waits for the predecessor before binding, preserving reload markers and recovering from dead predecessors.
- Added conservative tool execution classes and bounded concurrent execution for consecutive read-only batch calls while keeping mutations ordered.
- Added gateway bind/accept retry supervision and live runtime state reporting.
- Synchronized the committed lockfile with AlphaCode 1.0.63 so locked builds start reliably.

### Changed

- Pinned CI test/lint jobs to the repository's Rust 1.94.1 toolchain and enabled locked dependency resolution.
- Made release artifacts use the committed lockfile instead of mutating dependencies during publication.
- Added a product-wide 100Ã— reliability, performance, accuracy, UX, tools, skills, security, and quality execution plan.

## [1.0.60] - 2026-09-23

- Initial release.

