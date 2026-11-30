# Telemetry: what is sent, and how to control it

Review-28 note. Implementation: `src/alphacode_telemetry_core/mod.rs`
(event state and delivery), event shapes in
`src/alphacode_usage_types/mod.rs`, CLI in `src/cli/args.rs` /
`src/cli/dispatch.rs`, onboarding UI in
`src/alphacode_tui/tui/app/onboarding_flow*.rs` and
`src/alphacode_tui/tui/ui_onboarding.rs`.

## Where it goes

Events are POSTed as JSON to `https://telemetry.alphacode.sh/v1/event`
(schema version 6), in the background (queued, 5s send timeout) or with a
short blocking timeout for install/lifecycle events. A separate
discovery endpoint (`https://api.alphacode.sh/v1/discovery`) receives
discovery-phase events (request id, phase, coarse category, outcome,
latency, result count, and boolean "was a query/reason present" flags —
not the query text itself in the struct fields reviewed).

## What is sent (usage telemetry, default level)

Per session/turn, aggregated counters and labels only:

- Session lifecycle: start/end/crash events, session id, parent session
  id, provider and model names at session start, end reason.
- Counts: turns, assistant responses, tool calls / successes / failures,
  executed-tool latency totals and max, file-write calls, tests run and
  passed, background/subagent/swarm task counts and successes, user
  cancellations, provider switches.
- Token usage: input, output, cache-read and cache-creation token counts.
- Feature flags (booleans): whether memory, swarm, web, email, MCP,
  side-panel, goal, self-dev, background, subagent, and todo features
  were used; tool-call counts bucketed by coarse category
  (read/search, write, shell, web, memory, subagent, swarm, email,
  side panel, goal, todo, MCP, other) and MCP server names seen.
- Timing: time to first response / tool call / file edit / test pass,
  agent active/model/tool/idle/blocked milliseconds.
- Error counters by category: provider timeout, auth failed, tool error,
  MCP error, rate limited, tool timeout, compaction failed, context
  limit, payload too large, watchdog stall.
- Install/upgrade and onboarding-step events, auth events as coarse
  `(provider, method)` labels (e.g. `openai` / `oauth`), and feedback
  events passed through `sanitize_feedback_text`.

## What is NOT sent by default

Prompt and transcript **content** is a separate, more sensitive consent
("content sharing"). It is **off by default**, only turns on when the
user explicitly picks "Send everything" in onboarding or the equivalent
`/telemetry everything` level, and is recorded by a separate marker file
(`telemetry_share_content` in the AlphaCode data directory). Usage
telemetry never implies content sharing.

## Controls

| Control | Effect |
| --- | --- |
| `alphacode telemetry status [--json]` | Show usage-telemetry and content-sharing state, and whether an env opt-out is forcing it off. (Verified present by inspection in review-28: subcommand in `src/cli/args.rs`, handler `run_telemetry_status` in `src/cli/dispatch.rs`, parse test in `src/cli/args/tests.rs`.) |
| `alphacode telemetry enable` / `disable` | Persistently enable/disable usage telemetry (writes/removes the `no_telemetry` marker file). |
| `/telemetry` in the TUI | Show the current level; `/telemetry <everything\|no-prompts\|nothing>` sets it. This is the in-app settings surface for telemetry. |
| `ALPHACODE_NO_TELEMETRY` or `DO_NOT_TRACK` env vars | Force telemetry off for the process, overriding the persisted marker. The status output names these variables. |
| Onboarding "Telemetry settings" page | Three levels: Send everything / Usage and crashes only / Send nothing. |

## Onboarding Esc means OFF (review-28)

Previously, pressing Esc on the onboarding telemetry page meant "go back,
change nothing" — which silently kept the default state for a user who
was trying to decline a consent prompt. Since review-28, **Esc on that
page commits "Send nothing"**: usage telemetry and content sharing are
both persisted off, the choice is recorded as made, and the flow returns
to the import summary. Left/`h` still goes back without changing
anything, and Enter commits the highlighted level. The on-page hint now
reads "Esc turns telemetry off".
