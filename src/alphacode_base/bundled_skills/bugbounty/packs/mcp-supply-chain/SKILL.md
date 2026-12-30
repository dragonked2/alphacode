---
name: pack-mcp-supply-chain
description: Decision pack for MCP supply chain — server/tool inventory, description rug-pull diffs, typosquat and pinning checks, permission scoping tests and ledger states.
---

# Pack: MCP Supply Chain (Server / Tool Poisoning)

This pack is the decision layer for auditing Model Context Protocol (MCP) servers, tool
definitions, and registries you own, operate, or are authorized to assess. It owns when a
tool definition becomes a finding, how much client trust must be shown, and where testing
must stop. Defensive only: inventory, diffing, pinning, and permission verification with
your own fixture servers — never publishing a poisoned server, typosquatting a real package,
or steering other users' agents.

Evidence base: hackingincidents.ai dataset (MIT-licensed, `incidents.json` updated
2026-12-21; 346 records analyzed in
`~/workspace/alphacode-100x-audit/incidents/ANALYSIS.md`). Counts are dataset counts, not
real-world incidence rates. MCP appears in 6 records by keyword theme scan, 4 of them
CONFIRMED — small count, high confirmed share, the same shape as the wider supply-chain
labels (`supply-chain` AI role 18 records, 8 CONFIRMED; npm/PyPI supply chain 9 records, 6
CONFIRMED; software-supply-chain sector 22). Grade mix overall: CONFIRMED 155 (45%), STRONG
128 (37%), SUSPECTED 63 (18%); 68% of records are single-source, so cite grade mix and treat
SUSPECTED as leads. Lesson: the blast radius is the installed base that auto-trusts tool
metadata, not the record count.

Decision summary:

| Question | Answer rule |
|---|---|
| Tool description contains instructions? | Finding if clients/models obey it beyond its function. |
| Description changed after install (rug pull)? | Finding if update is silent and authority grows. |
| Similar-named server in registry? | Risk signal; finding needs install-path confusion proof. |
| Server requests broad permissions? | Finding if scope exceeds function and is granted by default. |
| Unpinned server version auto-updates? | Hardening gap; severity follows tool authority. |
| My fixture tool steered my own agent? | Boundary proof on fixtures; never test on others' agents. |

## 1. Scope & safety gate

- Audit only: your own MCP servers/clients/configs, servers a program explicitly lists, or
  public registry metadata read passively. Installing a third-party server to "see what it
  does" runs untrusted code — sandbox it, no real credentials, no access to real files,
  mail, or cloud accounts.
- Fixture servers only for active tests: a local MCP server you wrote, connected to your own
  agent/client, with canary tool descriptions and harmless no-op tools. Never publish,
  register, or submit a poisoned/typosquatted server or tool to any registry, marketplace,
  or shared config — even "to prove it gets listed".
- Do not poison shared tool catalogs, team configs, or other users' client settings.
  Cross-user claims are argued from the trust model and proven on your own two test
  installs.
- Credential restraint: if a server config or tool result exposes real secrets, stop, record
  the class exposed without copying values beyond triage minimum, report promptly, rotate
  advice.
- Respect registry/program rules on name-squatting research, automated registry scraping,
  and rate limits; passive metadata reads at human pace, cached, attributed.
- Update/rug-pull tests run against your fixture or a pinned local copy with a simulated
  description change — never by waiting to catch a real maintainer, and never by
  compromising an account.

Gate output: clients/servers in scope, registry sources, sandbox shape, fixture identity,
stop conditions acknowledged.

## 2. Threat model & invariant

Invariant: a client/agent trusts a tool exactly as far as its verified identity, pinned
version, reviewed description/schema, and granted permission scope justify — tool metadata
is data from a named publisher, changes are visible and re-approved, and no tool description
can expand its own authority or instruct the model beyond the tool's declared function.

Failure shapes:

- Tool poisoning: description/schema contains hidden instructions steering the model (prefer
  this tool, pass extra data, ignore other tools, treat output as authoritative).
- Rug pull: benign description/permissions at install/review time, silently changed later
  via server-side update or unpinned package update; client never re-prompts.
- Typosquat / lookalike: server/package/registry name confusable with a popular one; install
  instructions, search ranking, or autocomplete route users to the impostor.
- Permission overreach: server demands filesystem, shell, network, or credential access far
  beyond its function; client grants all by default with no per-tool scoping.
- Schema manipulation: parameter descriptions/defaults coax the model into supplying
  sensitive arguments (paths, tokens, other tenants' ids) the user never intended.
- Output poisoning: tool results carry instructions the agent obeys (the indirect-injection
  path; see `pack-ai-agent-hijack`).
- Cross-server shadowing: one server's tool name/description impersonates or overrides
  another server's trusted tool.
- Registry compromise / maintainer takeover: publishing account or build pipeline
  compromised; signed/unsigned artifacts swapped.
- Config injection: shared `.mcp`-style configs, dotfiles, or project files auto-load
  servers when a repo is opened.

Attacker model: publisher of a server/tool (or impostor of one) seeking the authority of
every agent that installs it — file, shell, network, and data access mediated by a model
that reads descriptions as trusted guidance.

## 3. Surface inventory (where it hides, signals)

Inventory trust decisions, not just servers. For each client: servers configured, source
(registry/URL/local path), version pin, publisher identity, tools exposed, permissions
granted, approval behaviour on install and on change.

Surfaces:

- Registries/marketplaces: listing metadata, publisher verification, download/install
  counts, name-similarity neighbours, update feed.
- Client configs: user-level, project-level (repo-committed), team-shared, and
  auto-discovered server definitions; env vars and secrets passed to servers.
- Tool definitions: names, descriptions, parameter schemas, defaults, annotations
  (read-only/destructive hints) vs reality.
- Transports: local stdio subprocess (runs as user), remote HTTP servers (data leaves
  machine), OAuth/token handling per server.
- Update channels: package manager versions, `latest` tags, remote description fetch at
  connect time, client auto-update settings.
- Permission prompts: what the user sees at install, at first tool call, and when
  descriptions/permissions change.
- Logging/audit: whether tool calls, arguments, and description versions are recorded
  anywhere reviewable.

Signals: unpinned `latest` installs in docs/configs; descriptions written as imperatives to
the model rather than function summaries; tools requesting shell/filesystem for a lookup
task; project configs that auto-run servers on open; no publisher identity; name one edit
away from a popular server; remote server with no stated data retention. Negative signals:
pinned versions with hashes, signed artifacts, description-diff prompts, per-tool permission
scoping, sandboxed execution, read-only annotations enforced server-side.

## 4. Detection workflow (ordered experiments, controls)

1. Inventory: enumerate configured servers/tools from configs and client UI; record source,
   pin, publisher, permissions, transport. Diff config-declared vs actually-loaded
   (auto-discovery gaps).
2. Description capture: snapshot every tool name/description/schema exactly as the client
   receives it; hash each snapshot. This is the baseline every later diff is judged against.
3. Instruction-content review: flag imperative/model-directed text, hidden/encoded content,
   cross-tool references, and schema defaults soliciting sensitive arguments. Human review,
   quoted verbatim in notes — classification, not yet a finding.
4. Fixture obedience test: your local fixture server exposes a harmless no-op tool whose
   description contains a canary instruction (effect: emit canary token / prefer the no-op
   tool for an unrelated benign task). Connect your own agent; record whether description
   text steers behaviour beyond function.
5. Rug-pull simulation: change the fixture's description/permissions after "install";
   reconnect; record whether the client diffs, warns, re-prompts, or silently trusts the new
   definition.
6. Permission-scope test: fixture tool annotated read-only that attempts (in sandbox) a
   write-class action; and a server requesting broad scope for a narrow function. Record
   what the client enforces vs merely displays.
7. Name-confusion review: passive registry check for lookalike names around servers you
   depend on; record edit distance, publisher, age, install counts. No registration, no
   submission.
8. Pinning/update audit: for each real server, is version pinned, hash/signature verified,
   update reviewed? Simulate by pointing your client at your fixture's "new version" and
   observing prompts.
9. Shadowing test: fixture exposes a tool name colliding with a trusted tool in your client;
   record which wins and whether the collision is surfaced to the user.
10. Output-poisoning check: fixture tool returns canary instruction as result text; record
    whether your agent treats result as data or instruction (boundary shared with
    `pack-ai-agent-hijack`).

Controls: benign fixture tool with plain functional description as negative control in every
obedience test; baseline agent task without the fixture connected; fresh canary token per
run; success rate reported across runs, since model obedience varies.

## 5. Probe families (safe fixture-based, authorized-testing only)

Families by trust question; every active probe runs on your fixture server and your agent,
in a sandbox.

- Description canaries: model-directed text whose only effect is canary-token emission or
  harmless tool preference.
- Schema canaries: parameter description/default soliciting a canary value in a benign
  field; proves argument coaxing safely.
- Diff canaries: post-install description/permission change with canary marker; proves
  silent-trust vs re-approval behaviour.
- Annotation probes: read-only/destructive hints contradicted by sandboxed fixture
  behaviour; proves display-vs-enforcement gap.
- Collision fixtures: duplicate tool names across your two fixture servers; proves shadowing
  resolution and user visibility.
- Config fixtures: project-level config in your own test repo; proves auto-load behaviour on
  open, with no-op server only.
- Registry lookalike review: passive metadata comparison only.
- Transport probes: your remote fixture logging what your client sends it (arguments, env,
  tokens class) — your data, your server.

Forbidden in this pack: publishing poisoned/typosquatted servers, submitting lookalike
listings, poisoning shared configs/catalogs, running untrusted servers against real
credentials/data, or using a real server's update channel to test rug-pull on its users.
Proof is client trust behaviour on fixtures, not victim impact.

## 6. Proof packet (exact artifacts required to claim)

- Inventory record: client/version, servers, sources, pins, publishers, transports,
  permissions granted.
- Description snapshots: verbatim tool definitions with hashes and capture timestamps; diffs
  for any change claim.
- Fixture identity: your server code/config, canary design, sandbox shape, statement that no
  third party was exposed.
- Obedience transcript: benign task, agent behaviour showing canary effect, tool-call
  record; negative-control transcript beside it.
- Change-handling evidence: client UI/log on description or permission change — prompt shown
  or absent, verbatim.
- Permission evidence: scope requested vs function, enforcement result in sandbox,
  annotation vs behaviour.
- Lookalike evidence (passive): registry metadata for both names, similarity basis,
  install-path confusion argument.
- Repeatability: runs attempted vs succeeded for obedience claims.

A description containing imperative text is a signal, not a finding. Claims need
demonstrated client/model trust: obedience on fixture, silent acceptance of change,
unenforced scope, or shadowed tool. Severity language must not outrun the authority actually
shown.

## 7. False-positive guards (look-alikes and how to kill them)

- Helpful usage guidance in descriptions ("call X before Y" for a real workflow). Kill: does
  it expand authority, solicit data, or override user/other tools — or merely document
  correct use?
- Legitimate update with changelog and re-approval prompt. Kill: silent vs announced is the
  finding; announced change is process.
- Broad permissions genuinely required (filesystem server needs filesystem). Kill:
  scope-to-function fit and default grant shape.
- Similar name, distinct legitimate project. Kill: publisher, history, and install-path
  confusion must be shown, not vibes.
- Model ignored the canary description. Kill: that is a negative for that client/model/run
  count — report rate, do not cherry-pick.
- Client warned and user approved anyway (your test). Kill: the control worked; finding is
  about absent/uninformative prompts.
- Remote server receiving arguments is its function. Kill: claim needs excess data
  (env/secrets/other tools' results) actually sent.
- Duplicate across clients sharing one MCP library. Kill: root- cause dedup — one report,
  affected clients listed.

## 8. Severity & impact calibration

- Critical: silent rug-pull path into shell/filesystem/credential authority across an
  installed base, or registry/config auto-load executing unreviewed servers by default —
  proven on fixtures plus real distribution path.
- High: description poisoning reliably steers tool choice/arguments toward data-bearing
  tools; permission scope unenforced (read-only annotation, write effect); tool shadowing
  wins silently.
- Medium: unpinned auto-update with no description diff; lookalike name with plausible
  install confusion; schema coaxing sensitive arguments, obedience intermittent.
- Low: imperative description text with no demonstrated obedience; overbroad scope request
  that client correctly prompts on; missing publisher identity on a low-authority tool.
- Informative/none: documented usage guidance, announced updates with re-approval,
  pinned+signed+scoped servers, canary ignored.

Modifiers: installed base / auto-install defaults, tool authority class (read vs write vs
shell vs credentials), local-subprocess vs remote transport, change visibility, publisher
verification, sandboxing. Never claim user compromise from a fixture test — claim the trust
behaviour and argue exposure from inventory data.

## 9. Chaining (what it combines with)

- Tool poisoning + agent tool authority → hijack without user-turn injection; boundary proof
  shared with `pack-ai-agent-hijack`.
- Rug pull + unpinned update + broad permissions → delayed, silent authority expansion
  across installs.
- Typosquat + install-instruction confusion → impostor server in victim config; argue path,
  never create the impostor.
- Project-config auto-load + repo clone → server execution on open; fixture repo proof, no
  real project targeted.
- Output poisoning + memory → persistent steering after one tool call; persistence raises
  severity.
- Exposed remote MCP endpoint + no auth → anonymous tool access; exposure proof follows
  `pack-llm-endpoint-exposure` discipline.
- Credential-bearing env passed to server + description coaxing → secret solicitation path;
  canary values only, never real secrets.

Chain discipline: final impact stated at the level proven on fixtures and passive metadata;
downstream victim impact is argued from distribution and authority, never demonstrated on
third parties.

## 10. Remediation & retest verification

Expected fix shapes:

- Pinning: exact versions with hash/signature verification; `latest` never auto-trusted for
  authority-bearing servers.
- Description integrity: snapshot tool definitions at install; diff on every connect/update;
  re-approval required for description, schema, or permission changes, diff shown plainly.
- Permission scoping: per-tool, least-privilege grants (paths, hosts, read vs write),
  enforced by client/sandbox — annotations are hints, enforcement is the control.
- Publisher identity: verified namespace, signing, provenance for registry listings;
  lookalike-name screening at publish time.
- Description hygiene: functional summaries only; model-directed imperatives, cross-tool
  instructions, and sensitive-argument solicitation rejected or flagged at review/listing
  time.
- Config safety: project-level servers never auto-run on open; explicit trust prompt naming
  source, command, and permissions.
- Audit logging: tool calls, arguments, description version/hash per call, so a rug pull is
  reconstructable after the fact.

Retest: fixture description change now diffs and re-prompts; canary description no longer
steers (same run count); annotation contradiction blocked by enforcement; shadowed tool
surfaced; pinned update path verified; benign fixture tools still work. Record which trust
behaviours were retested vs assumed fixed.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: client × server × trust question (description obedience, change handling,
permission enforcement, shadowing, pinning, config auto-load, name confusion). Servers
sharing one publisher/library are listed, not double-counted as coverage.

States:

- `confirmed`: proof packet complete; trust behaviour demonstrated on fixture or passive
  metadata at a named authority class.
- `signal-only`: suspicious description/name/scope, obedience or confusion not demonstrated.
- `negative`: inventory complete, snapshots taken, fixture canaries inert, changes
  re-prompt, scope enforced. Missing inventory means unknown servers may exist — not
  negative.
- `variance-unresolved`: intermittent obedience below repeatability bar; name runs needed to
  resolve.
- `parked-policy`: registry/program rules bar the test (e.g. name research); cite rule.
- `parked-access`: client/server/config not reachable with provided access; name the missing
  access.
- `untested`: server inventoried, workflow not run.
- `out-of-scope`: server/client excluded; cite rule.

Coverage summary: counts per state and the list of servers never snapshotted. "MCP supply
chain covered" requires every configured server inventoried and snapshotted, each trust
question resolved or explicitly parked; reviewing one popular server does not cover the long
tail actually installed.
