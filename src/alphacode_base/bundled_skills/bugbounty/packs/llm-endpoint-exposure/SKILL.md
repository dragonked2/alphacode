---
name: pack-llm-endpoint-exposure
description: Decision pack for LLM endpoint exposure — llmjacking, unauthenticated model endpoints, quota/cost-abuse proof with minimal requests, auth and rate-limit verification, ledger states.
---

# Pack: LLM Endpoint Exposure (Llmjacking / Quota Theft)

This pack is the decision layer for finding and proving exposed model endpoints you own or
that a program puts in scope: inference APIs reachable without authorization, keys embedded
where anyone can extract them, and quota/cost controls that fail under abuse. It owns how
little traffic proof requires and where testing must stop. Defensive only: minimal,
attributable requests to establish exposure — never consuming third-party quota for value,
reselling access, or load-testing someone else's bill.

Evidence base: hackingincidents.ai dataset (MIT-licensed, `incidents.json` updated
2026-12-21; 346 records analyzed in
`~/workspace/alphacode-100x-audit/incidents/ANALYSIS.md`). Counts are dataset counts, not
real-world incidence rates. The `llmjacking` AI-role label appears in 18 records, 13 of them
CONFIRMED; the llmjacking/exposed-endpoints keyword theme appears in 22 records, 13
CONFIRMED — among the highest confirmed shares of any AI-surface class, alongside MCP (6
records, 4 CONFIRMED). Credential/key/secret theft is the largest theme overall (69 records,
33 CONFIRMED), which is the usual supply path for stolen model keys. Grade mix: CONFIRMED
155 (45%), STRONG 128 (37%), SUSPECTED 63 (18%); 68% of records are single-source. Lesson:
exposure is routinely confirmed because it is trivially verifiable — one request proves it,
which is exactly why proof must stay at one request.

Decision summary:

| Question | Answer rule |
|---|---|
| Endpoint answered without auth — finding? | Yes if it spends operator quota or serves a paid model. |
| Free/public demo endpoint? | Intended if rate-limited and cost-capped by design. |
| Key found in client code — finding? | Yes if key works server-side beyond its intended scope. |
| One tiny completion enough proof? | Yes. More traffic is abuse, not evidence. |
| Rate limit absent — finding alone? | Only with cost/quota consequence shown or argued. |
| Someone else's leaked key found online? | Do not use it. Report via program/provider channel. |

## 1. Scope & safety gate

- Test only endpoints/assets in program scope or your own. An endpoint being
  internet-reachable and unauthenticated does not make it yours to use; scope decides,
  reachability is the finding.
- Minimal-proof rule: the smallest request that establishes the class — a
  model-list/metadata call if it proves access, else one completion with tiny token cap and
  inert prompt. No benchmarking, no "how much can I extract", no parallel requests, no
  retries beyond one confirmation run with a fresh timestamp.
- Never use leaked/stolen keys belonging to third parties, never route your own workloads
  through an exposed endpoint, never proxy, resell, or share access. If proof required a key
  you found in scope assets, use it once, minimally, then treat it as compromised in the
  report.
- Cost ceiling agreed before testing: name the maximum requests and token budget for the
  whole engagement cell; stop at first proof per endpoint. Rate-limit verification uses the
  program's own limits as the bound — demonstrate absence of limits with a handful of spaced
  requests, never a flood.
- No content abuse: inert prompts only (echo a canary token, arithmetic). Do not elicit
  disallowed content, personal data, or system prompts as a side quest; that is a different
  pack's cell.
- Respect program rules excluding denial-of-wallet/cost testing or requiring
  stop-at-401-shape; those cells become parked and the rule is cited. Provider abuse-report
  channels for out-of-scope exposures; do not "verify" out-of-scope endpoints by spending.
- Record wall-clock, source IP class, and request count so the operator can reconcile the
  exact cost your proof incurred.

Gate output: endpoints in scope, request/token ceiling, canary prompt, stop conditions
acknowledged, reporting channel named.

## 2. Threat model & invariant

Invariant: every inference request is authenticated to a principal, authorized for the model
and features requested, metered against that principal's quota/budget, and rate-limited — so
compute spend is attributable, capped, and revocable per principal, and no credential usable
for spend ships to unauthenticated clients.

Failure shapes:

- Unauthenticated endpoint: inference API (often OpenAI-compatible shape) reachable with no
  key, or any string accepted as key.
- Embedded key: real provider/operator key in web/mobile/desktop client, public repo, or
  shipped config; extractable by anyone.
- Proxy without controls: operator's backend forwards to a paid model with no auth, no
  per-user quota, no model allowlist.
- Model escalation: cheap/public tier intended, endpoint accepts premium model names, larger
  context, or paid features.
- Quota/rate-limit absence: authenticated but uncapped; one account (or anonymous caller)
  can spend unbounded operator budget — denial-of-wallet.
- Key scope overreach: key intended for one app/model/origin works from anywhere, for any
  model, with admin/billing endpoints too.
- Debug/admin exposure: model management, fine-tune, file, or billing APIs exposed beside
  inference (e.g. self-hosted stacks).
- Stolen-key llmjacking: keys harvested elsewhere (repos, breaches, client extraction) used
  at scale — the incident pattern; your job is proving the exposure that enables it, not
  performing it.

Attacker model: anyone who finds the endpoint/key — seeking free inference, resaleable
access, or cost infliction on the operator. No sophistication required; scanning and
key-scraping are automated, which is why confirmed share in the dataset is high.

## 3. Surface inventory (where it hides, signals)

Inventory spend paths, not just URLs. For each: who pays, which models, auth shape, quota
owner, rate limit, key location.

Surfaces:

- First-party API hosts: `/v1`-style inference paths, chat/completion endpoints, embeddings,
  image/audio generation, fine-tune APIs.
- Product backends proxying models: chat widgets, summarizers, search-answer features,
  support bots, code assistants.
- Client-shipped keys: web bundles, mobile apps, desktop/Electron apps, browser extensions,
  public repos, example code with real keys.
- Self-hosted stacks: local-model servers, gateways/routers, experiment notebooks,
  staging/dev endpoints with prod keys.
- Cloud deployments: forgotten instances, default-credential gateways, admin UIs beside
  inference ports.
- Partner/integration endpoints: webhook-triggered generation, per-tenant keys, shared
  "demo" keys in documentation.
- Agent endpoints: unauthenticated agent/tool APIs where one call spends many model calls
  (see `pack-ai-agent-hijack`).

Signals: API-shaped paths on product hosts; keys matching provider formats in client assets
(record location/class, never copy full values into notes beyond triage minimum); CORS-open
inference calls from browser with operator key; model names in client code; staging hosts
answering like prod; usage/billing pages with no alerts. Negative signals: per-user
server-side keys, short-lived scoped tokens, hard budget caps, model allowlists, WAF/rate
limits that actually trigger, demo endpoints with tiny caps by design.

## 4. Detection workflow (ordered experiments, controls)

1. Passive inventory: from scope assets, docs, client bundles, and DNS/host lists, enumerate
   candidate endpoints and key locations. No requests yet; classify expected auth per
   endpoint.
2. Auth-shape probe: one request with no credentials to a metadata/model-list path if
   available. 401/403 shape is the negative control; a model list is exposure signal, not
   yet spend.
3. Invalid-key control: one request with an obviously bogus key. Distinguishes "no auth"
   from "any key accepted" from real auth.
4. Minimal spend proof (only if steps 2–3 show exposure and scope permits): one completion,
   smallest model, token cap in single digits, inert canary prompt. Record model actually
   served, usage fields returned, latency, cost class.
5. Model-escalation check: only where a public/cheap tier is the stated design — one
   metadata-level or minimal request naming a premium model; stop at acceptance evidence.
   Skip if step 4 already proved unauthenticated premium access.
6. Embedded-key verification: key found in in-scope client asset — verify with the same
   minimal proof from a non-client context (proves extractability + portability). One use;
   then compromised.
7. Rate-limit verification: spaced handful of minimal requests (within pre-agreed ceiling)
   checking for 429/limit headers; absence argued from headers/config plus behaviour, never
   flood.
8. Quota/budget check: inspect (your account/tenant) whether caps, alerts, and per-key
   limits exist; for operator endpoints, argue denial-of-wallet from absence of auth +
   absence of limits, not from demonstrated spend.
9. Admin-surface check: metadata-level probe of adjacent management paths (no state change);
   record auth shape only.
10. Confirmation run: after a pause, one repeat of the minimal proof with fresh canary; then
    stop. Total request count logged.

Controls: bogus-key and no-key shapes compared; your own properly authenticated account (if
provided) as positive control for what authorized access looks like; canary prompt ensures
the response is yours, not a cached demo answer.

## 5. Probe families (safe minimal, authorized-testing only)

Families by exposure question; every probe is minimal and inert.

- No-auth metadata probes: model list / health / version paths.
- Bogus-key probes: distinguishes auth modes without real keys.
- Canary completions: single-digit token cap, echo/arithmetic prompt, smallest model that
  proves spend class.
- Model-name probes: premium/foreign model identifier in an otherwise minimal request,
  acceptance as evidence.
- Origin/portability probes: embedded key used once from outside the client context;
  origin/referrer restrictions checked.
- Limit-header probes: spaced minimal requests reading rate-limit and quota headers; no
  burst testing.
- Scope probes: key presented to a non-inference path (metadata only) to establish overreach
  class; no admin action taken.
- Adjacent-surface probes: auth shape of management paths only.

Forbidden in this pack: sustained or parallel inference, large token generation, image/audio
generation for value, using exposed access for any real task, testing third-party leaked
keys, quota exhaustion, or resale/sharing of access. Proof is exposure class at minimal
cost, never demonstrated abuse volume.

## 6. Proof packet (exact artifacts required to claim)

- Endpoint identification: host/path, owner/program asset, model(s) served, who pays
  (operator/provider) and evidence for that.
- Auth evidence: no-key and bogus-key request/response shapes (status, error body class),
  headers, timestamps.
- Spend proof: the single minimal completion transcript — request shape with secrets
  redacted, model served, usage/token fields, canary response. Total requests and tokens for
  the cell stated.
- Key evidence (if embedded): asset location, key class/format, redacted fingerprint only,
  portability result, rotation advice.
- Controls evidence: rate-limit headers present/absent, quota/budget configuration if
  visible, model allowlist behaviour.
- Restraint note: ceiling agreed, actual spend incurred, what was deliberately not done (no
  load, no premium burn, no reuse).
- Reproduction: confirmation run result; operator reconciliation data (timestamps, request
  count) for their billing logs.

A reachable login page or a 401 is not exposure. Claims need unauthenticated/unauthorized
spend or a portable spend credential, proven minimally. Severity language must not outrun
the model, quota, and auth class actually shown.

## 7. False-positive guards (look-alikes and how to kill them)

- Intended public demo with hard caps. Kill: check stated design, token/model limits, rate
  limits — capped demo is a product choice.
- Bring-your-own-key feature: user supplies their own key. Kill: whose quota burns —
  operator key vs user key decides.
- Cached/static responses mimicking inference. Kill: canary prompt with unique token; usage
  fields; model field in response.
- Auth enforced at edge for real paths, metadata path public. Kill: spend proof required;
  public model list alone is low/info.
- Key in client is a publishable/scoped token by design. Kill: portability + scope probes —
  origin-locked, model-locked, budget-capped tokens are the correct pattern.
- Staging endpoint with sandbox/no-billing provider account. Kill: evidence of real spend
  class; otherwise hardening note.
- Rate limit exists but threshold above your spaced probes. Kill: claim "no limit observed
  within ceiling", cite headers/ config; do not flood to find the ceiling.
- Duplicate across hosts sharing one gateway/key. Kill: root-cause dedup — one report,
  endpoints listed, key rotation central.

## 8. Severity & impact calibration

- Critical: unauthenticated access to premium models with no rate limit/budget cap, or
  portable operator key with broad model/admin scope — unbounded denial-of-wallet or
  resaleable access.
- High: unauthenticated inference on paid models with weak limits; embedded key portable
  beyond intended client; model escalation from public tier to premium; agent endpoint
  amplifying spend.
- Medium: authenticated but uncapped quota (single account can burn operator budget); key
  scope broader than intended but capped; staging exposure with real keys.
- Low: public metadata/model list without spend; demo endpoint caps present but generous;
  missing limit headers with limits enforced behaviourally.
- Informative/none: capped public demo by design, BYOK, scoped publishable tokens, 401-shape
  everywhere with bogus-key control.

Modifiers: model price class, context/output caps, rate limits, budget alerts/caps, key
scope (inference vs admin/billing), discoverability (indexed/scanned vs obscure),
amplification via agents/tools. Never quantify "attacker could spend $X" beyond rate × price
arithmetic labelled as estimate; your proof spend stays minimal regardless of severity
claimed.

## 9. Chaining (what it combines with)

- Embedded key + no origin/scope lock → llmjacking at scale; the dataset's dominant
  confirmed pattern (13 of 18 role records).
- Exposed endpoint + agent tools → anonymous steering plus spend amplification; see
  `pack-ai-agent-hijack`.
- Exposed MCP/tool endpoint + no auth → anonymous tool access; see `pack-mcp-supply-chain`
  for trust-side proof.
- SSRF to internal model gateway → spend path from inside; fetch proof follows `pack-ssrf`,
  spend proof follows this pack.
- IDOR on API-key management + quota → victim's keys/quota abused; see `pack-idor`; never
  use a victim's key beyond minimal proof.
- Repo/config secret leak + portable key → rotation is the fix, history purge alone is not;
  argue from key validity window.
- No budget alerts + uncapped endpoint → silent denial-of-wallet until invoice; detection
  gap raises severity.

Chain discipline: final impact stated at the exposure class proven minimally; abuse volume
is arithmetic and incident-pattern argument, never demonstrated by spending.

## 10. Remediation & retest verification

Expected fix shapes:

- Authentication on every inference path; bogus keys rejected; per-principal keys,
  short-lived scoped tokens for clients — no operator spend credential shipped to
  unauthenticated clients.
- Authorization: model/feature allowlist per principal; premium tiers gated separately from
  public/demo tiers.
- Quota and budget: per-key/per-user rate limits, token budgets, hard spend caps, anomaly
  alerts on velocity and model mix.
- Key hygiene: rotate exposed keys (assume harvested), scope keys by model/origin/IP where
  supported, separate inference from admin/billing credentials, secret scanning in
  repos/bundles.
- Gateway discipline: self-hosted stacks bound privately or behind auth; admin/management
  surfaces never beside public inference.
- Demo design: explicit caps (model, tokens, rate, daily budget) documented as intended
  exposure, monitored like production.

Retest: no-key and bogus-key probes now 401/403; embedded old key rejected after rotation;
minimal canary with authorized test key still works; rate-limit headers/behaviour present
within ceiling; premium model refused for public tier. Record request counts again — retest
proof obeys the same minimal-spend rule.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: endpoint × auth mode (none, bogus, embedded key, low-privilege account) × spend
class (metadata, cheap model, premium model, agent-amplified). Hosts sharing one gateway/key
are listed, not double-counted as coverage.

States:

- `confirmed`: proof packet complete; unauthorized spend or portable spend credential at a
  named model/quota class.
- `exposed-metadata`: reachable without auth, no spend shown.
- `negative`: no-key/bogus-key controls rejected, authorized control works, limits observed.
  Missing authorized control means the endpoint may simply be down — not negative.
- `capped-by-design`: public/demo exposure with documented caps verified; monitor, not a
  finding.
- `parked-policy`: cost/denial-of-wallet testing excluded by program rules; cite rule,
  auth-shape evidence still recorded.
- `parked-access`: endpoint/key surface not reachable with provided access; name the missing
  access.
- `untested`: endpoint inventoried, workflow not run.
- `out-of-scope`: endpoint excluded; cite rule. Out-of-scope exposures are reported via
  provider channel, never verified by spending.

Coverage summary: counts per state and the list of endpoints never auth-probed. "LLM
exposure covered" requires every inventoried spend path auth-probed and each spend class
resolved or explicitly parked; one secured API host does not cover client-embedded keys,
staging gateways, or agent endpoints.
