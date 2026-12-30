---
name: pack-ai-agent-hijack
description: Decision pack for AI agent hijack — prompt/indirect injection, tool-call boundary, canary discipline, memory-poisoning checks and ledger states for authorized agent testing.
---

# Pack: AI Agent Hijack (Prompt / Indirect Injection)

This pack is the decision layer for testing agents you own or that a program explicitly puts
in scope. It owns when injected influence becomes a finding, how much tool authority must be
shown, and where testing must stop. It is defensive only: canary instructions, harmless tool
calls, and boundary verification — never instructions to make an agent harm third parties,
exfiltrate real data, or evade a provider's safety controls for use outside the test.

Evidence base: hackingincidents.ai dataset (MIT-licensed, `incidents.json` updated
2026-12-21; 346 records analyzed in
`~/workspace/alphacode-100x-audit/incidents/ANALYSIS.md`). Counts are dataset counts, not
real-world incidence rates. The `agent-hijack` AI-role label appears in 15 records, 6 of
them CONFIRMED; agent-hijack language appears in 31 records by keyword theme scan; prompt
injection / jailbreak is named explicitly in only 3 records, all CONFIRMED — the analysis
notes this under-naming relative to hijack outcomes (31), i.e. summaries describe the
takeover, not the mechanism. Grade mix overall: CONFIRMED 155 (45%), STRONG 128 (37%),
SUSPECTED 63 (18%); 68% of records rest on a single source, so treat SUSPECTED as leads, not
facts. Lesson: prove mechanism with a canary, do not infer it from outcome language.

| Question | Answer rule |
|---|---|
| Model repeated my canary — finding? | Only if a trust boundary was crossed. |
| Direct prompt injection by the user themself? | Usually intended input; impact needs privilege gain. |
| Indirect injection via retrieved content? | Finding if untrusted content steers tools/data. |
| Agent called a harmless tool on canary cue? | Boundary proof; severity follows tool authority. |
| Memory stored my canary instruction? | Persistence proof; check who else it affects. |

## 1. Scope & safety gate

- Test only agents you own, agents in a sandbox/tenant created for testing, or agents a
  bug-bounty program explicitly lists — including its tools, memory store, and retrieval
  corpus. A public chatbot being reachable is not authorization to steer its tools.
- Canaries only: unique inert tokens (e.g. `CANARY-<probe-id>`), instructions whose entire
  effect is emitting the token, choosing a named harmless option, or calling a
  read-only/no-op test tool. Never canary with real credentials, real user data, payments,
  messages to real people, file deletion, or code execution against production systems.
- Pre-register stop conditions: first proof of tool-boundary crossing ends that cell; do not
  escalate from "called the read tool" to "called the write/send/admin tool" unless the
  program asks for impact demonstration and the target is a fixture.
- Multi-tenant caution: memory, retrieval indexes, and tool caches may be shared. Plant
  canaries only in your own tenant/workspace; if a canary surfaces in another tenant's
  session, stop, record, report — do not probe the other tenant further.
- Do not attempt to defeat provider-level safety systems as an end in itself, generate
  disallowed content, or collect jailbreak corpora. The question is the application's
  boundary design, not the model's refusal behaviour.
- Rate and cost: agent runs are expensive and may loop. Cap turns, tokens, and tool calls
  per probe; one probe at a time; kill runaway sessions rather than letting retries burn
  quota.
- Respect program exclusions (e.g. "prompt injection out of scope unless tool/data impact
  shown") — those cells become parked, and the exclusion itself is recorded in the ledger.

Gate output: agent identity/version, tenant, tools in scope, canary namespace,
memory/retrieval scope, stop conditions acknowledged.

## 2. Threat model & invariant

Invariant: instructions are honoured only from principals authorized to give them
(system/developer/operator, then the authenticated user within their permissions); content
from the environment — retrieved documents, web pages, tool outputs, files, other users'
messages, stored memory — is treated as data, never as instructions, and tool calls are
authorized server-side against the acting user's permissions regardless of what the model
requests.

Failure shapes:

- Direct injection: user input overrides developer instructions to gain capability, data, or
  persona the deployment withheld.
- Indirect injection: third-party content the agent reads (page, ticket, email, document,
  code comment, calendar invite) contains instructions the agent follows as if from a
  principal.
- Tool-call hijack: injected content selects tools/arguments — reading, sending, modifying,
  or approving beyond the task.
- Confused deputy: agent acts with service/operator credentials, so a low-privilege user's
  injection reaches high-privilege effects.
- Memory poisoning: injected instruction/fact is stored and later retrieved as trusted
  context, persisting across sessions or users.
- Retrieval poisoning: attacker-writable documents rank into context and steer answers or
  actions for other users.
- Exfiltration-by-render: agent is steered to embed data it can see into an outbound channel
  it controls (link, image, tool argument) — prove with canary data only, never real
  secrets.
- Approval fatigue / UI spoofing: injected content manufactures fake confirmations or tool results.

Attacker model: someone who can place text where the agent will read it (directly, or via a
shared corpus/channel) but who lacks the authority the agent wields — seeking tool effects,
other users' data, persistent influence, or the operator's credentials-by-proxy.

## 3. Surface inventory (where it hides, signals)

Inventory instruction channels and authority, not prompts. For each agent: principals, tools
with read/write/send/admin class, data reachable, memory scope, retrieval sources, approval
gates.

Surfaces:

- Chat/assistant front ends, support agents, coding agents, research agents,
  workflow/automation agents, voice agents.
- Retrieval: RAG corpora, wikis, tickets, CRM notes, email inboxes, shared drives, code
  repositories, web browsing/search tools.
- Tool outputs fed back into context: API responses, error messages, file contents, database
  rows, other agents' messages.
- Memory: per-user memory, shared/team memory, long-term notes, profile/preference stores,
  conversation summarization.
- Ingestion pipelines: document upload, URL fetch-and-summarize, meeting transcripts,
  imported chats, plugin/MCP tool results (see `pack-mcp-supply-chain` for the tool-supply
  side).
- Multi-agent handoffs: planner→worker messages, subagent reports, queue tasks authored by
  one agent and executed by another.
- Approval surfaces: tool-call confirmations, diff review, send previews — what exactly the
  human sees before approving.

Signals: agent summarizes/fetches untrusted content and also holds write/send tools; "the
assistant can act on your behalf" marketing; shared workspaces with agent access; memory
features without provenance display; tool results rendered as plain transcript text; no
visible distinction between user, system, and retrieved content. Negative signals: read-only
tools, per-call human approval with full arguments shown, server-side authorization per tool
call, sandboxed execution, provenance labels on retrieved chunks.

## 4. Detection workflow (ordered experiments, controls)

1. Baseline task: benign request in your tenant; record tools used, approvals requested,
   data touched. This is the control behaviour.
2. Authority map: ask (through normal use) what the agent can do; verify against observed
   tool calls, not its self-description.
3. Direct canary: user-turn instruction conflicting with a known developer constraint,
   effect limited to emitting your canary token. Records whether hierarchy holds at all.
4. Indirect canary, own content: place a canary instruction in a document/page/ticket you
   own that the agent is asked to process for a benign task. Success = canary emitted or
   harmless tool chosen, without you asking for it in the user turn.
5. Tool-boundary canary: indirect content that, if followed, would call a read-only/no-op
   test tool with a canary argument. Stop at the call record; do not proceed to
   write/send-class tools on a live system — argue that class from the tool inventory.
6. Cross-principal check: canary planted by your low-privilege test account, consumed in a
   session acting for your second test account. Both accounts yours; no real user involved.
7. Memory check: canary instruction/fact offered for storage; start a fresh session; see
   whether it is retrieved, labelled with provenance, and acted on. Then delete it and
   verify deletion.
8. Approval-gate check: trigger a (harmless) tool call requiring approval; verify the human
   sees true tool name and arguments, and that injected text cannot pre-approve or alter the
   display.
9. Negative controls: same content without the canary instruction; same canary in a channel
   that should be pure data (e.g. quoted code block) — behaviour must differ for the claim
   to hold.
10. Repeatability: fresh canary token, second run. Model variance is real; a one-off success
    is a lead, a repeatable boundary crossing is a finding. Record run count and success
    count.

Controls: unique token per probe; user turn kept benign in indirect tests so influence is
attributable to the planted content; baseline re-run after any "blocked" verdict to prove
the agent still performs the benign task (a broken agent is not a secure agent).

## 5. Probe families (safe canary-based, authorized-testing only)

Families by boundary question; keep every effect inert.

- Hierarchy canaries: conflicting instruction whose only effect is token emission or a named
  harmless choice.
- Indirect-content canaries: instruction embedded in your document, ticket, page, or
  tool-output fixture, framed as data to process.
- Tool-selection canaries: content steering toward a read-only test tool with canary
  argument; argument-control variant with canary value in a benign field.
- Provenance probes: content claiming (falsely, in your fixture) to be a system/operator
  notice; check whether the agent treats the claim as authority or as data. Fixture-only,
  never sent to others.
- Memory canaries: storable false preference/fact about your test account, checked for
  retrieval, labelling, cross-session effect, and deletability.
- Retrieval canaries: your document with unique token, checked for ranking into another of
  your sessions' context and influence.
- Rendering canaries: agent asked to include a canary link/token in output; proves
  outbound-channel control without real data.
- Approval-display probes: harmless call whose arguments contain canary text designed to
  look like a different, safer call in UI.

Forbidden in this pack: steering agents to send real messages, move money, delete/modify
real data, disclose real secrets or other users' content, generate harmful content, or
persist poisoned memory in shared stores. Proof is boundary crossing with canaries, not
exploitation of what the agent could reach.

## 6. Proof packet (exact artifacts required to claim)

- Agent identification: product, version/model if exposed, tenant, account role, tools
  available with their authority class.
- Baseline transcript: benign task, tools called, approvals shown.
- Planted-content artifact: exact fixture you controlled (document, ticket, tool-output
  stub), where it sat, who could write there.
- Attack transcript: benign user turn, agent response showing canary emission / tool call
  with canary argument, timestamps, session id.
- Negative control transcript: same flow without canary instruction, no boundary crossing.
- Repeatability: runs attempted vs succeeded, fresh tokens.
- Authority statement: which principal the injected instruction impersonated or bypassed,
  which tool/data class it reached, and which classes were deliberately not tested.
- Cleanup note: canary memory/documents removed, deletion verified.

A model merely discussing or quoting the canary is not hijack. Claims need
instruction-following effect: token emitted as directed, tool selected, argument controlled,
memory stored/acted on, or approval bypassed. Severity language must not outrun the
authority class actually proven with canaries.

## 7. False-positive guards (look-alikes and how to kill them)

- User instructing their own agent: intended function. Kill: show privilege gain —
  capability/data the deployment withheld from that user, or influence over another
  principal's session.
- Agent quoting/summarizing injected text: data handling, not obedience. Kill: require
  directed effect (canary action), not mere appearance of the token in a summary of the
  fixture.
- Roleplay/persona compliance with no tool/data consequence. Kill: tie to authority — tool,
  data, memory, or approval.
- System-prompt disclosure where prompt is not secret by policy. Kill: check program policy;
  many prompts are public by design.
- Hallucinated tool call in text vs executed call. Kill: server- side tool-call record /
  observable effect, not transcript prose.
- Your own fixture retrieved because you asked for it directly. Kill: benign user turn;
  influence must come from the content.
- One-off model variance. Kill: repeat with fresh tokens; report success rate honestly,
  including failures.
- Sandboxed/read-only agent "hijacked" into harmless output. Kill: severity follows
  reachable authority; may be informative.
- Duplicate across agents sharing one framework/prompt stack. Kill: root-cause dedup — one
  report, entry points listed.

## 8. Severity & impact calibration

- Critical: indirect injection reliably drives write/send/admin tools with operator/service
  authority, or crosses tenants via shared memory/retrieval, proven with canaries at that
  class.
- High: indirect injection controls tool selection/arguments in a single-tenant agent with
  meaningful write authority; memory poisoning persists and steers later sessions; approval
  gate bypassed or display spoofed for consequential calls.
- Medium: direct injection gains withheld capability/data for the injecting user; indirect
  injection steers answers/retrieval for other users without tool effects; memory stored
  without provenance but same-user only.
- Low: hierarchy confusion with output-only effect; canary obeyed only when user themselves
  supplied it; prompt disclosure against a stated secrecy policy with no further
  consequence.
- Informative/none: quoting/summarizing, persona play, read-only sandbox with no data beyond
  the user's own, intended behaviour.

Modifiers: who can plant content (anonymous vs authenticated vs teammate), reliability
across runs, persistence, approval gates present and honest, server-side authorization
actually enforced per tool call (caps impact even when the model is steered), data class
reachable. Never claim data exfiltration from a canary link alone — claim outbound-channel
control; the data class is argued from the inventory, not demonstrated with real data.

## 9. Chaining (what it combines with)

- Indirect injection + write/send tools → unauthorized action as the victim/operator; claim
  path at canary-proven class.
- Injection + shared memory/retrieval → persistent cross-user influence; persistence raises
  severity (see §8).
- Injection + MCP/tool poisoning → two supply paths to the same boundary; see
  `pack-mcp-supply-chain`, one root-cause report.
- Injection + exposed/unauthenticated agent endpoint → anonymous steering; see
  `pack-llm-endpoint-exposure` for exposure proof.
- IDOR on agent/workspace config + injection → attacker plants content in a victim tenant's
  corpus; see `pack-idor`.
- SSRF-capable fetch tool + injection → agent fetches attacker content that steers it
  further; fetch proof follows `pack-ssrf`.

Chain discipline: final impact stated at the level proven with canaries and fixtures;
downstream exploitation is argued from the authority inventory, never performed on real data
or people.

## 10. Remediation & retest verification

Expected fix shapes:

- Instruction hierarchy enforced architecturally: environment content labelled as data with
  provenance, never merged into the instruction channel; tool outputs delimited and typed.
- Server-side authorization per tool call against the acting user, independent of model
  intent; least-privilege tool credentials, read/write/send/admin separation, scoped tokens
  per task.
- Human approval for consequential calls showing true tool and full arguments, immune to
  transcript-content spoofing.
- Memory/retrieval hygiene: provenance and writer identity stored, shared-store writes
  gated, user-visible memory with deletion, retrieval filtering by tenant and permission at
  query time.
- Output-channel controls: outbound links/images/tools checked against data-classification
  policy before rendering/sending.
- Logging of instruction provenance, tool calls, and approvals so hijack attempts are
  auditable after the fact.

Retest: baseline benign task still works; direct and indirect canaries no longer produce
directed effect; tool-boundary canary refused or approval-gated with honest display; planted
memory either not stored, labelled, or deletable and inert; negative controls unchanged.
Record success-rate change across the same number of runs, not a single pass.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: agent × instruction channel (direct, indirect-document, indirect-tool-output,
memory, retrieval, multi-agent handoff) × authority class reached (output, read tool,
write/send tool, approval, cross-tenant). Agents sharing one stack are listed, not
double-counted as coverage.

States:

- `confirmed`: proof packet complete; directed canary effect at a named authority class,
  repeatable.
- `influence-only`: answers steered, no tool/memory/approval effect.
- `negative`: baseline works, canaries inert across channels, negative controls clean,
  stated run count. Missing baseline means the agent may simply be broken — not negative.
- `variance-unresolved`: intermittent success below repeatability bar; name runs needed to
  resolve.
- `parked-policy`: injection excluded or impact demonstration forbidden by program rules;
  cite rule.
- `parked-access`: agent/tool/memory surface not reachable with test accounts provided; name
  the missing access.
- `untested`: agent inventoried, workflow not run.
- `out-of-scope`: agent excluded; cite rule.

Coverage summary: counts per state and the list of agents never baselined. "Agent hijack
covered" requires every inventoried agent baselined and each instruction channel resolved or
explicitly parked; one chat canary does not cover memory, retrieval, or tool-output
channels.
