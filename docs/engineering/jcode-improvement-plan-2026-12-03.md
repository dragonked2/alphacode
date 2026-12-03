# Alphacode improvement plan from jcode fixes

Review date: 3 December 2026. Alphacode: `b5e96850af9e522ea556afd26397666d60fbd65b` (1.1.32), including the existing working-tree edit to `src/alphacode_app_core/tool/bash.rs`. jcode: [`c7c2d52ad0bfb87b5041d3f7b61751cf02738c4e`](https://github.com/1jehuang/jcode/commit/c7c2d52ad0bfb87b5041d3f7b61751cf02738c4e), immediately after the 1.4.1 release preparation.

Alphacode should first address credential inheritance, configuration loss, partial patch application, Anthropic stream decoding, compaction validation, MCP tool identity collisions, and Windows mouse setup. Several other jcode fixes already have corresponding protections in Alphacode. Copying whole upstream modules would risk discarding those protections.

## Coverage and interpretation

The accompanying [inventory](jcode-review-2026-12-03/README.md) indexes all 106 release changelog files, all 1,068 changelog entries, all 12,679 reachable commits, and the 1,392 closed GitHub items returned during this review. It includes per-commit comparisons of affected files against the current Alphacode tree. The changelog has 462 entries in `fixes`; additional fixes occur in highlights and improvements. Duplicate release descriptions and cherry-picked commits remain individually traceable rather than being counted as distinct bugs.

The behavioral review below contains 29 scoped records. **This is a complete source inventory, not a claim that every historical bug has been individually reproduced or ruled out in Alphacode.** Unresolved rows stay explicitly unverified. Source similarity, a test name, a closed ticket, or a commit subject does not establish behavioral parity. The inventory separates those kinds of evidence.

The closed-item snapshot contains 901 issues and 491 pull requests. Issues are marked completed (820), not planned (79), or duplicate (2). Only 219 of the closed PRs are merged. Completed includes feature requests. Closure timelines and merge metadata were collected separately; the normalized inventory excludes comment bodies and personal information. Even a closing commit does not by itself prove a bug fix or its applicability to Alphacode.

No production source was changed, and the pre-existing `bash.rs` edit was preserved. Full Cargo checks and application end-to-end tests were not run for this documentation review. Findings labeled present below are supported by concrete source paths; runtime consequences still need the proposed regression tests unless a probe is described explicitly.

## Missing fixes and related gaps

Paths below are repository-relative and line numbers refer to the reviewed working tree. Full upstream SHAs and links are retained in the structured inventory.

### G01 Windows mouse reports can leak into input

**P1, present in source.** [`5a8fb8589`](https://github.com/1jehuang/jcode/commit/5a8fb85899d2ad5e43c4f113f2f7284eea683d7c) removes the request for urxvt mouse reporting on Windows because ConPTY cannot decode those reports. Alphacode still sends `ESC[?1015h` in `src/cli/terminal.rs:21`; its test at line 856 explicitly expects that mode. Changing just the escape constant would leave the regression assertion wrong.

Use SGR reporting and clear stale 1015 state when entering TUI mode. Check the session-picker mouse re-enable path as well as initial startup and terminal restoration. Acceptance: mouse hover, drag, scroll, picker exit/re-entry, and reload never insert escape text into the composer in Windows Terminal. Keep the bounded console queue and event order; measure input-to-frame-flush median and tail latency while idle, after model selection, and during streaming.

### G02 MCP subprocesses inherit provider credentials

**P1, present in source.** jcode [issue 771](https://github.com/1jehuang/jcode/issues/771) and [fix ce73f28d4](https://github.com/1jehuang/jcode/commit/ce73f28d46dc51efa7efa269b6cd522a7aa9981f) address ambient provider secrets reaching MCP executables. Alphacode collects all process variables at `src/alphacode_base/mcp/client.rs:227`, extends them with server configuration, and passes them to the child. Project-config trust checks reduce which executables may run, but do not isolate credentials from an approved executable.

Construct a child environment with explicit rules for sensitive credentials and app configuration. Explicit server `env` entries should still work. Remember that omitting a key from `.envs()` does not remove inherited variables: use `env_clear` with a deliberate inheritance policy, or explicitly remove denied names. Preserve required platform variables and proxy/certificate behavior.

Acceptance: launch a fake MCP server with synthetic provider tokens in the parent; tokens are absent unless explicitly configured. Exercise session-owned and shared-pool launches, initialization failure, cancellation, Windows, and Unix. Never use real credentials in fixtures.

### G03 Settings mutations can replace an invalid config with defaults

**P1, present in source.** jcode [fix 7aeceed14](https://github.com/1jehuang/jcode/commit/7aeceed14cf11ff04a47a46ab627cb6e3270a48c) preserves invalid files during settings changes. Alphacode has a strict loader, but `Config::mutate_config` calls forgiving `Self::load()` at `src/alphacode_base/config/config_file.rs:141`. That loader converts a parse/read failure into defaults, and the mutator subsequently saves them.

Use a strict read-for-update path. Missing files may start from defaults; malformed or unreadable existing files must return an actionable error and remain untouched. Preserve the existing atomic storage helper and locking. Separately evaluate an interprocess lock: the current static mutex only serializes threads in one process.

Acceptance: malformed TOML, access denied, and a failed read leave the original bytes unchanged after every settings mutation. A missing file is created successfully. Concurrent CLI and daemon updates retain both independent field changes. Distinguish these failure modes from already-supported lenient parsing of selected display enums.

### G04 Patch tools do not preflight an entire batch

**P1, partially covered.** jcode [fix 9d22cbb8e](https://github.com/1jehuang/jcode/commit/9d22cbb8ecad6df840b22737439aa5164091fa31) validates every file and rechecks preimages before writes. Alphacode's unified patch implementation validates all hunks within one file (`src/alphacode_app_core/tool/patch.rs:404`) and already tests stale later hunks and CRLF handling. However, its execute loop at line 161 applies files sequentially. A stale second file can fail after the first file has changed.

Codex-format `apply_patch` similarly checks dangerous paths and add/move destinations before execution (`src/alphacode_app_core/tool/apply_patch.rs:222`), but validates update chunks inside the mutation loop at line 361. Its description promises atomic multi-file changes more broadly than this implementation guarantees.

Split parsing, snapshot validation, result preparation, and mutation into explicit phases for both entry points, including unified-diff delegation. Reject duplicate or conflicting path operations, validate deletes, and compare preimages again before committing. Define rollback behavior for I/O failures separately: preflight prevents stale-input partial application but does not make multiple filesystem operations crash-atomic.

Acceptance: a valid first-file update plus an invalid second-file update makes zero changes. Repeat with create, delete, move, duplicate paths, CRLF, missing final newline, protected targets, and a concurrent edit between preparation and commit. Keep existing per-file stale-hunk and newline tests.

### G05 Anthropic can corrupt UTF8 split across transport chunks

**P1, present in source.** jcode [issue 2087](https://github.com/1jehuang/jcode/issues/2087) and [fix 6a75170d7](https://github.com/1jehuang/jcode/commit/6a75170d76bbca5f32728ae7a5a5f15ee4f3630f) introduce incremental decoding for Anthropic and Copilot. Alphacode's Copilot path uses `Utf8StreamDecoder`, but Anthropic still calls `String::from_utf8_lossy(&chunk)` at `src/alphacode_provider_anthropic_runtime/mod.rs:1700` before event reassembly. Splitting a character across chunks inserts replacement characters before the original bytes can be reunited.

Reuse `src/alphacode_core/util.rs:160`, retaining its incomplete-byte state until the next chunk and handling final flush explicitly. Do not confuse UTF-8 byte reassembly with JSON/tool-argument reassembly; both are needed.

Acceptance: a fake Anthropic SSE endpoint splits Arabic, CJK, emoji, tool names, and tool argument strings at every byte position. Received text and JSON must exactly match the input without U+FFFD replacements. Keep buffer caps, timeout behavior, and completion-marker validation. The isolated decoding probe found corruption at 10 of 16 split positions for `مرحبا中🙂`; this demonstrates the decoding operation, not a live provider test.

### G06 Invalid compaction summaries can hide original context

**P1, present in source.** jcode [issue 2089](https://github.com/1jehuang/jcode/issues/2089) and [fix 3587784eb](https://github.com/1jehuang/jcode/commit/3587784eb946565de9dbe579429c54636c32fc1e) reject empty/refused summaries and preserve the original messages. Alphacode's text fallback returns any string from `complete_simple` at `src/alphacode_base/compaction.rs:1928`; the application path installs that string and advances `compacted_count` at lines 1324–1332. The default `complete_simple` implementation (`src/alphacode_provider_core/mod.rs:525`) accumulates text and ignores non-text events, including stop metadata.

Validate terminal status, nonempty summary text, and refusal-shaped output before accepting compaction. Keep structured stop information available rather than relying exclusively on English phrase matching. Preserve native encrypted compaction as a distinct valid artifact. On rejection, retain the active summary and message coverage and use a bounded retry policy.

Acceptance: empty output, whitespace, refusal/content-filter/safety endings, interrupted streams, and short refusal text never advance coverage. A normal summary that quotes a historical refusal remains valid. Cover background compaction and transfer compaction, including races with emergency compaction.

### G07 Typed configuration saves lose unknown tables

**P2, analogous data-preservation gap.** jcode [fix 029151721](https://github.com/1jehuang/jcode/commit/02915172166b461b970d744c303ac292605a91b3) preserves Desktop-owned TOML tables. Alphacode's `Config` (`src/alphacode_base/config.rs:472`) has no catch-all field and `save` serializes that typed struct. Unrecognized tables accepted during deserialization are consequently absent from the rewrite.

Alphacode's current GUI state uses SQLite, so this is not evidence that its GUI settings have the identical jcode bug. Preserve unknown configuration sections when changing known fields, through a document-preserving mutation or an explicitly scoped extra-table representation. Test a future/custom table surviving a CLI settings change, with comments retained if document preservation is promised.

### G08 MCP dispatch identities can overwrite each other

**P1, present in source.** jcode [fix beeb0e207](https://github.com/1jehuang/jcode/commit/beeb0e2070692723a53ac12f7b55ae214f7710d9) preserves independently callable MCP identities after naming collisions. Alphacode builds names with `format!("mcp__{}__{}", server_name, tool_def.name)` in `src/alphacode_base/mcp/tool.rs:150`; registry insertion uses `HashMap::insert` at `src/alphacode_app_core/tool/mod.rs:2271`.

For example, `(server="a__b", tool="c")` and `(server="a", tool="b__c")` both become `mcp__a__b__c`. This is a concrete collision in the current encoding, even without provider-specific sanitization. The later registration can replace the earlier target.

Use stable aliases backed by the original `(server, tool)` tuple. Enforce uniqueness after sanitization and length truncation, and keep the same identity map for catalog publication, dispatch, permissions, batch calls, and dynamic reconnects.

Acceptance: separator-containing names, hyphens, Unicode, long names, normalization collisions, and reconnects preserve two independently callable fake servers with distinct policies. Return a clear error instead of silently replacing a different identity if alias generation fails.

### G09 Anthropic lacks the new HTTP1 fallback

**P2, capability gap; a user-visible failure is not reproduced.** jcode [fix f8f34fb98](https://github.com/1jehuang/jcode/commit/f8f34fb98b0e2a4772da8c880d01d0e7f43e434b) retries specific pre-header HTTP/2 keepalive failures over HTTP/1.1. Alphacode classifies HTTP/2 faults as transient and configures keepalive, but the shared request sender executes the existing client at `src/alphacode_provider_core/transport.rs:63`; no `http1_only` fallback was found in the provider code reviewed.

Add a narrowly classified fallback only after a controllable transport fixture demonstrates need. Keep headers, endpoint, credentials, request body, cancellation, request budgets, and retry limits intact. Never replay a stream after provider-managed side effects merely because a network error occurred. jcode's adaptive uplink/compression fixes are not automatically applicable: Alphacode was not found to implement the same adaptive measurement.

### G10 MCP request deadlines cannot be configured per server

**P2, capability gap.** jcode [fix c0c3c96c9](https://github.com/1jehuang/jcode/commit/c0c3c96c9fcbf11169cdf29edb852b1ed0c8461a) adds server-specific reply deadlines. Alphacode hardcodes 30 seconds at `src/alphacode_base/mcp/client.rs:103`; `McpServerConfig` has no corresponding timeout field.

Add a validated per-server request timeout with a bounded default. Preserve the existing deadline around both writer backpressure and response wait, and keep connection-handshake deadlines distinct. Acceptance: one slow server can use a longer deadline without extending other servers' waits; cancellation and transport closure immediately clean pending slots.

### S01 A shared Anthropic SSE framing weakness

**P2, present in both projects; not an upstream fix to port.** Both pinned Anthropic parsers look for `\n\n` and retain only the last `data:` line. Alphacode's parser is at `src/alphacode_provider_anthropic_runtime/mod.rs:1966`. An isolated Rust probe using the extracted parser accepted an LF frame and rejected the equivalent CRLF frame. jcode's OpenRouter CRLF fix does not establish that Anthropic was fixed too.

Use the existing shared SSE framing helpers and combine data lines according to the event format. Acceptance: LF, CRLF, mixed chunk boundaries, comments/heartbeats, multiple data lines, and an incomplete final frame have explicit outcomes. Keep this labeled as a shared weakness rather than counting it as a missing jcode fix.

## Existing protections to retain

These are source-level checks, not claims that the full application was tested during this review. A combined upstream release sentence can cover more than the specific protected behavior below.

| Record | Upstream behavior | Alphacode evidence and assessment |
| --- | --- | --- |
| C01 | Fragmented OpenRouter UTF8 and CRLF/multiline SSE | `src/alphacode_provider_openrouter/stream.rs:21`, decoder at line 40; tests include `multibyte_chars_split_across_tcp_chunks_survive_poll_next` and `parse_next_event_keeps_all_data_lines_within_one_event`. Does not cover Anthropic G05/S01. |
| C02 | OpenAI Responses UTF8 chunk splits, issue 1944 | `src/alphacode_provider_openai/stream.rs:852` uses an incremental decoder and shared frame boundaries. |
| C03 | Copilot UTF8 chunk splits, issue 2087 | `src/alphacode_provider_copilot_runtime/mod.rs:717` uses `decode_into`. Anthropic remains exposed. |
| C04 | MCP pending calls wake on exit | `src/alphacode_base/mcp/client.rs:117`; tests `closed_transport_wakes_pending_calls_and_rejects_new_ones`, `aborting_a_request_discards_its_response_slot`, and `request_timeout_includes_writer_backpressure_and_cleans_up`. The broader duplicate-spawn claim in the release still needs separate verification. |
| C05 | Session-owned MCP working directory and pool exclusion | `src/alphacode_base/mcp/client.rs:240` and `src/alphacode_base/mcp/pool.rs:83`; `connect_in_dir_sets_subprocess_cwd`. |
| C06 | Project MCP config resolved from session cwd | `src/alphacode_app_core/tool/mod.rs:2294` exposes the directory-aware registration path. Verify every caller when changing startup. |
| C07 | Memory scoped to project cwd | `src/alphacode_app_core/tool/memory.rs:46`; `project_scope_round_trips_with_working_dir`. |
| C08 | Image format-label correction | `src/alphacode_base/provider/image_clamp.rs:98`; JPEG/PNG mismatch tests at lines 509 and 529. |
| C09 | Unknown display enum does not discard the whole config | `src/alphacode_config_types/serde_lenient.rs:14`; several targeted unknown-enum tests. This does not prevent arbitrary invalid TOML loss in G03. |
| C10 | Background command stdin disconnected | `src/alphacode_app_core/tool/bash.rs:2573` sets `Stdio::null()`. This file already had a user edit when reviewed. |
| C11 | TUI reconnect loop bounded | `src/alphacode_tui/tui/app/remote/reconnect.rs:715` defines silent reconnect and reload recovery limits; terminal and transient error tests remain distinct. |
| C12 | Resume search survives list refresh | `src/alphacode_tui/tui/session_picker.rs:656` preserves query state, invalidates cached search references, and restores selection by ID. A live refresh render test remains useful. |
| C13 | CRLF patches and stale later hunks within one file | `src/alphacode_app_core/tool/patch.rs:482`, `:504`, `:514` contain regression tests. Batch-level coverage remains missing in G04. |
| C14 | Incomplete platform releases stay draft | `.github/workflows/release.yml:81`, `:681`, `:749` create a draft, require build jobs, and publish only after verification. CI on the exact tagged revision remains required before a future publish. |
| C15 | OpenAI schema normalization | `src/alphacode_provider_core/openai_schema.rs:415` and nested/strict compatibility tests. This does not certify every new schema or gateway. |
| C16 | Transient network classification and retry hints | `src/alphacode_provider_core/transport.rs:194` and `retry_after.rs:47`; HTTP2 keepalive tests exist. G09 is a narrower missing fallback. |

## Partial parity and remaining checks

**C17 Image retention:** Alphacode already clamps dimensions and base64 size and has request-size recovery, including `test_strip_oversized_images_drops_oldest_first`. That does not establish jcode's 13th-screenshot retention and cache-prefix guarantees. Do not transplant the 48 MiB threshold blindly: Alphacode's emergency image budget is 12 MiB and its provider limits differ. Exercise 12/13/20/21 screenshots, cumulative bytes, provider switches, reloads, cache-key stability, and the newest oversized image.

**C18 Latest Gemini retry commit:** Alphacode already has `send_with_retry`, shared retry accounting, and a deliberate test that returns the first 429 instead of sleeping inside a nested retry loop (`src/alphacode_provider_gemini_runtime/mod.rs:1577`). jcode's latest API-key interaction/stream retry change must be evaluated against the outer retry layer. Adding another independent retry loop could amplify requests. Check 429, Retry-After, 5xx, cancellation, streaming failures, and hard quota exhaustion for each supported authentication route.

The remaining inventory is organized by suggested subsystem, but those routes are search aids rather than applicability verdicts. Complete the behavioral comparison in these workstreams:

| Workstream | Checks needed before declaring parity |
| --- | --- |
| Session persistence and IPC | Queued text/images survive disconnect and reload; subscribe-before-attach avoids early-event loss; checkpointing and SIGTERM do not duplicate or lose messages; malformed frames are bounded; attachment IDs isolate concurrent clients. |
| Swarm scheduling and cancellation | Mutation dedup is atomic; retries cannot replay stale success; coordinator cancellation reaches only intended descendants; reservations last through wake/fanout; lock ordering cannot deadlock; model/profile/effort survive attach and reload. |
| Provider routes and credentials | Explicit selection wins over inherited defaults; catalogs remain scoped by profile and authentication mode; refreshes during busy turns are applied; unknown models retain declared context/capabilities; stale credentials recover without silently switching the wrong account. |
| Tool framing and replay | Interleaved calls retain distinct IDs and arguments; missing/duplicate results are repaired correctly; native search/thinking blocks survive provider switches and interruption; malformed calls have a bounded correction budget. |
| Usage and cache accounting | Failed/cancelled/background requests retain usage; cache writes are not double counted; reasoning/tool-use tokens are counted; compaction resets the right cache baseline; rejected attempts do not leak stale UI rows. |
| Windows processes and pipes | Named-pipe probes do not consume real connections; detached process trees terminate; background helpers never flash consoles; ownership checks resist stale PID reuse; timeout paths do not strand processes. |
| Browser bridge and handoff | Browser identity survives scoping, reconnect and multi-browser operation; stale bridges fail promptly; timeout causes remain visible; screenshot/transcript memory is bounded. |
| TUI rendering and input | Unicode-safe truncation, paste/Enter ordering, rapid Esc, wide-cell selection, image cache eviction, resize and tiny panes, side-panel clearing, and terminal-mode restoration. Use buffer assertions for wording changes. |
| Hooks, skills and project boundaries | Trusted executable resolution, inherited environment, prompt deduplication, dynamic skill cache stability, output limits, and session cwd propagation. |
| Security dependencies and releases | Compare exact Cargo.lock versions and target reachability with current advisories; run the repository audit process. A dependency upgrade in jcode does not prove Alphacode has the vulnerability. Test every promised release asset and require CI for the exact tag. |
| Platform-specific or absent surfaces | Establish whether an equivalent exists before assigning a bug: jcode TypeScript SDK, Jarvis voice, companion apps, macOS brokers, Termux installers, cloud/serverless tools, and self-development workflows. Absence of a matching filename alone is insufficient. |

## Delivery order and acceptance

1. **Protect data and credentials:** G02, G03, G04, G06, G08. Give each change an adversarial regression fixture before implementation. Keep changes separately reviewable; do not bundle a provider rewrite with storage changes.
2. **Correct active user-facing failures:** G01 and G05. Update the mouse-mode assertion with the code. Add byte-boundary streaming fixtures and perform Windows Terminal input/flush latency checks. Include S01 if the shared parser change can stay narrowly scoped.
3. **Improve compatibility deliberately:** G07, G09, G10, then C17/C18. Agree the configuration round-trip contract and retry ownership before implementation; retain existing budget and cancellation safeguards.
4. **Close the remaining inventory:** work through the subsystem matrix, link each verified row to its regression test, and split composite release items into separate behaviors. A row can close as protected, reproduced, not applicable with a reachability explanation, or intentionally deferred with a reason. `different` source and `unverified` are not “bug present” verdicts.

For each implementation, first run its focused tests and affected rendering tests. Load the VS 2022 MSVC environment in the same PowerShell process, keep `CARGO_TARGET_DIR` at `C:\Users\or0to\AppData\Local\Temp\alphacode-target`, and follow `AGENTS.md`. Final code gates are `cargo fmt --all -- --check`, `cargo check --workspace`, `cargo check --workspace --tests`, `cargo test --lib`, and `cargo clippy --lib -- -D warnings`; use `make check-strict` and `make clippy-strict` when applying CI's strict flags so normal artifacts stay warm. This repository's `src/alphacode_*` directories are modules, not Cargo packages.

## Evidence and validation

The [inventory README](jcode-review-2026-12-03/README.md) explains source comparison, closure evidence, counts, and machine-readable fields. [Review records](jcode-review-2026-12-03/findings.json) tie each scoped result to local lines and upstream commits/issues. [Probe source](jcode-review-2026-12-03/anthropic-parser-probe.rs) contains the extracted Anthropic event parser with a small standalone harness; its [output](jcode-review-2026-12-03/probe-output.txt) records the observed framing and decoding behavior. It does not exercise a live provider, the async request loop, or the actual terminal.

Source material: [jcode repository](https://github.com/1jehuang/jcode), its [pinned changelog index](https://github.com/1jehuang/jcode/blob/c7c2d52ad0bfb87b5041d3f7b61751cf02738c4e/changelog/index.json), [changelog conventions](https://github.com/1jehuang/jcode/blob/c7c2d52ad0bfb87b5041d3f7b61751cf02738c4e/changelog/README.md), commit history, and closed GitHub issue/PR metadata. jcode is MIT licensed; upstream entry wording and code excerpts remain attributed to that project.
