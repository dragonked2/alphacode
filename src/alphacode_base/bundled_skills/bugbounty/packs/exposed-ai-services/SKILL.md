---
name: pack-exposed-ai-services
description: Defensive decision pack for exposed AI services — Ollama/model servers, agent runtimes, vector databases, and admin UIs; exposure inventory, auth verification, and data-access proof ceilings.
---

# Pack: Exposed AI Services (Defensive)

This pack decides when a reachable AI service is a finding and how far proof may go. Model
servers, agent runtimes, vector stores, and their admin UIs are often deployed with no
authentication because they were built for localhost. The finding is unauthenticated reach to
a capability or data class — never the data itself, and never use of someone else's compute
beyond the minimum proof the program allows.

Decision summary:

| Question | Answer rule |
|---|---|
| AI service port reachable — finding? | Only if it answers without required auth. |
| Model list visible — severity? | Low alone; rises with inference/admin/data. |
| Unauthenticated inference works? | Proof ceiling: one trivial request, then stop. |
| Vector DB collections enumerable? | Names/counts are proof; do not read records. |
| Admin UI loads a login page? | Not exposed; verify auth actually enforced. |

## 1. Scope & safety gate

- Only hosts, ranges, and cloud accounts in written scope. Internet-wide scanning for exposed
  AI services is out of method; discovery uses the target's own asset inventory, DNS,
  certificates, and in-scope address space.
- Proof ceilings, agreed before testing and never exceeded for a stronger
  screenshot:
  - Inference: at most one minimal, benign request (or the program's stated
    limit) to prove unauthenticated use; no load, no batch, no content
    generation beyond a trivial completion.
  - Data stores: collection/index names and counts only; no record,
    embedding, document, or prompt-history retrieval.
  - Admin/agent surfaces: reachability and capability listing only; no
    configuration change, no tool invocation with side effects, no agent
    tasking.
  - Credentials/keys found in responses: stop, do not use them, record class
    only, report promptly (see `pack-headers` restraint norms).
- No model extraction, no weight download, no fine-tune/upload, no deletion or poisoning of
  indexes, no persistence mechanisms.
- Cost harm is harm: unauthenticated inference on a metered backend spends the owner's money;
  the single proof request is the budget.
- Rate: fingerprint gently; these services are often single-GPU boxes where parallel probes
  are a denial of service.
- If the service appears to belong to a third party (shared hosting, customer tenant, vendor
  demo), stop and clarify scope before proof.

Gate output: in-scope assets, permitted proof ceiling per service class, request budget, stop
conditions acknowledged.

## 2. Threat model & invariant

Invariant: every AI service that can spend compute, read organizational data, invoke tools, or
change configuration requires authentication and authorization appropriate to that capability,
on every network path that reaches it — not only through the intended front door.

Failure shapes:

- Localhost-assumption deployment: service binds all interfaces with auth disabled or absent
  by design (common for local model servers).
- Reverse-proxy bypass: UI requires login, but the backend API port is directly reachable
  without it.
- Auth on read, open on write: listing requires a token; creation, deletion, or config
  endpoints do not (or the reverse).
- Default/weak credentials on admin UIs, notebooks, and dashboards.
- Vector DB exposure: unauthenticated query over embeddings/documents that encode private
  corpora; metadata often contains source text.
- Agent runtime exposure: unauthenticated task submission to an agent holding tools,
  credentials, or internal network position.
- Gateway misconfiguration: API gateway enforces keys, but origin is reachable directly, or a
  staging route skips the key check.
- Debug/metrics leakage: health, metrics, or model-info endpoints disclose versions, paths,
  GPU/host details aiding further attack.
- Multi-tenant bleed: one tenant's key or namespace reaches another tenant's models, indexes,
  or agent sessions.
- Forgotten instances: dev, demo, and evaluation deployments with production data or keys,
  outside the asset inventory.

Attacker model: unauthenticated remote party seeking free compute (llmjacking), organizational
data via retrieval stores, tool/agent execution inside the network, or a foothold service to
pivot from. Assume discovery is automated and continuous; "nobody knows the port" is not a
control.

## 3. Surface inventory (where it hides, signals)

Inventory services, not ports. For each: owner, intended audience, auth claimed,
data/compute/tool capability, network paths.

Service surfaces:

- Local model servers (e.g. Ollama-style APIs): model list/pull/delete, generate/chat
  endpoints, embeddings.
- Inference servers and gateways: OpenAI-compatible endpoints, text-generation UIs,
  image/audio generation services.
- Agent runtimes and frameworks: task/run APIs, tool registries, session/memory stores,
  workflow builders with execution rights.
- Vector databases and search: collection/index APIs, query and upsert endpoints, admin
  consoles.
- Notebooks and experiment trackers: Jupyter-style servers, MLflow-style UIs, model
  registries — code execution by design.
- Admin/observability UIs: dashboards, prompt/log viewers, eval tools, tracing UIs containing
  prompts and outputs.
- Data pipelines: ingestion endpoints, document loaders, embedding workers with source-system
  credentials.
- Plugin/tool servers: MCP-style tool endpoints, function-calling backends,
  browser/computer-use agents (see `pack-mcp-supply-chain` where present for the supply-chain
  claim).

Signals: service banners and default ports in in-scope ranges, DNS names like `ai.`, `llm.`,
`ollama.`, `vector.`, `agent.`, staging/demo subdomains, certificates for forgotten hosts, JS
bundles referencing backend API origins, error messages naming the framework, cloud security
groups opening non-standard ports to the world. Negative signals matter too: SSO-fronted UI
with no direct backend route, gateway-only access with origin locked down — record them.

Incident evidence (hackingincidents.ai dataset, MIT-licensed, updated 2026-12-21, 346 records;
dataset counts, not incidence rates): theme llmjacking/exposed endpoints 22 (13 CONFIRMED);
AI-role llmjacking 18 (13 CONFIRMED); sector ai-platforms 22; agent-hijack role 15 (6
CONFIRMED). Overall grades: CONFIRMED 155, STRONG 128, SUSPECTED 63; 68% single-source, so
non-confirmed counts are leads. The analysis lesson: AI surfaces are targets, not just tools —
unauthenticated model endpoints are exploited as found.

## 4. Detection workflow (ordered experiments, controls)

1. Asset inventory first: from scope documents, DNS, certificates, and cloud/network listings
   provided or in scope; mark owner and intended audience per service before sending any
   probe.
2. Reachability fingerprint: one benign request to the service root or documented health
   endpoint; record status, banner/version class, and whether auth is challenged. No
   credential guessing here.
3. Unauthenticated capability check, read-only first: model list, collection names, agent/tool
   list, version/info — whichever the service exposes — recording exactly what an anonymous
   caller gets.
4. Auth-enforcement control: repeat with an invalid/absent token vs. the documented auth
   mechanism; a service that ignores bad tokens has no auth, whatever its docs claim.
5. Front-door vs back-door comparison: test the intended UI/gateway path and the direct
   backend path; divergence is the finding shape.
6. Write-capability check without writing: use method/route evidence, OPTIONS-style metadata,
   or a deliberately invalid payload that proves the route is unauthenticated without creating
   anything. Never create, delete, pull, or upload to prove write access.
7. Inference proof (only if in ceiling): one minimal benign request; record that it succeeded
   unauthenticated, token counts, latency. Stop there — no quality, jailbreak, or load
   testing.
8. Data-access ceiling check: collection/index names and counts only; if a query endpoint is
   unauthenticated, an empty/count-only query is the ceiling. No record or document retrieval.
9. Tenant isolation check (only with two authorized test tenants): tenant A's key against
   tenant B's namespace, read-only listing.
10. Exposure-path attribution: determine why it is reachable — security group, bind address,
   proxy rule, forgotten instance — from configuration evidence, for the remediation section.

Controls: a known-authenticated service in scope as positive control (auth challenge
observed); an invalid-token request as negative control; re-check after any "not exposed"
verdict that the service was actually up (health endpoint) so downtime is not read as safety.

## 5. Probe families (safe canary-based, authorized-testing only)

Families by capability question; keep every probe inside the ceiling.

- Fingerprint probes: root/health/version endpoints, banner and header capture,
  TLS/certificate identity for ownership checks.
- Anonymous read probes: model/collection/agent/tool listings, metrics and info endpoints,
  OpenAPI/schema documents.
- Auth-differential probes: no token vs invalid token vs valid test token, per route class
  (read, write, admin, inference).
- Route-shape probes: invalid-payload requests proving a write/admin route is reachable
  unauthenticated without side effects.
- Single inference canary: one trivial prompt, minimal tokens, benign content, recorded once.
- Count-only data probes: collection counts, index statistics, namespace listings — never
  record content.
- Path-divergence probes: same capability via gateway, via origin, via alternate hostname/IP,
  via staging route.
- Default-credential check: only where program rules explicitly permit, vendor-documented
  defaults only, one attempt, lockout-aware; otherwise parked and reported as untested.

Forbidden in this pack: bulk inference or compute abuse, model/weight download, data/record
extraction, index modification or poisoning, agent tasking with tools, config changes,
credential use, scanning outside scope. Proof is capability class, not exploitation of it.

## 6. Proof packet (exact artifacts required to claim)

- Service identification: host, port/path, service/framework class, owner/intended audience,
  discovery source (inventory/DNS/cert).
- Anonymous transcript: exact requests and response excerpts showing capability without
  credentials, timestamps, source network position.
- Auth-differential evidence: invalid-token result proving auth is absent/ignored, or
  front-door vs back-door divergence transcript.
- Capability statement: compute (inference), data (collections/counts), tools/agents,
  admin/config, code execution — which were proven, which were deliberately not exercised and
  why.
- Single-inference record if used: request size, success, token count; explicit statement that
  no further inference was run.
- Exposure-path attribution: bind/security-group/proxy/inventory gap, with configuration
  evidence where available.
- Data-class note without data: e.g. "3 collections, names suggest support-ticket corpus; no
  records read."
- Restraint note: ceilings observed, no downloads, no writes, no credential use.
- Reproduction: second anonymous check at a later time, same result, ruling out a transient
  deployment window — or note if it closed.

Reachability alone supports "service exposed". Unauthenticated capability claims need the
anonymous transcript; data-impact claims need collection-class evidence, never extracted
records.

## 7. False-positive guards (look-alikes and how to kill them)

- Intentionally public demo: rate-limited, sandboxed, no org data. Kill:
  owner/intended-audience evidence; demo with production keys or data is still a finding,
  labelled as such.
- Login page present but API open: UI auth is not service auth. Kill: direct API anonymous
  transcript (this is the real finding shape).
- Auth challenged but any token accepted: looks protected in a screenshot. Kill: invalid-token
  differential.
- Honeypot/decoy service: fake models, no real capability. Kill: capability proof —
  inference/counts that behave like fixtures; report as suspected decoy rather than confirmed
  exposure.
- Shared/vendor host not owned by target. Kill: ownership attribution before proof;
  out-of-scope third party means stop, not test.
- Read-only model list on an otherwise locked service. Kill: check inference/write/admin route
  classes before rating; list-only is low.
- Network-position artefact: reachable only from tester VPN/allowlist. Kill: confirm
  reachability class — internet, partner, internal — and rate for the actual audience.
- Version banner without capability: info disclosure only. Kill: capability checks decide; do
  not borrow severity from CVEs of the named version without a reachable vulnerable route.
- Duplicate instances of one deployment template. Kill: root-cause dedup — one report,
  instances listed, template fix named.

## 8. Severity & impact calibration

- Critical: unauthenticated agent/tool execution or notebook code execution with internal
  network position or credentials; admin control over production AI platform.
- High: unauthenticated inference on metered/owned compute at scale, unauthenticated vector-DB
  query over private corpora (collection class proven), write/admin routes open (model
  pull/delete, config).
- Medium: unauthenticated inference on small self-hosted capacity, collection/model
  enumeration with sensitive naming, metrics/log UIs exposing prompts or paths,
  tenant-isolation read bleed.
- Low: model/version listing only, health/metrics without sensitive content, demo exposure
  with no data/keys but poor hygiene.
- Informative/none: auth enforced on all paths, invalid tokens rejected, origin locked to
  gateway, intended public read-only API with rate limits and no data class at risk.

Modifiers: internet vs internal reachability, data sensitivity class of collections,
tool/credential reach of agents, metered-cost exposure, GPU/compute value, and whether
exposure is a forgotten instance (inventory failure) vs known service misconfigured. Dataset
counts above describe incident frequency, not this target's exploitability; rate the proven
capability.

## 9. Chaining (what it combines with)

- Exposed vector DB + retrieval app → private corpus disclosure path; claim collection class,
  do not extract (see data-access ceiling).
- Exposed agent runtime + tool credentials → internal action path; argue from tool list, never
  task the agent.
- Exposed notebook/tracker + cloud metadata reach → credential path; see `pack-ssrf` restraint
  rules, claim reach class only.
- Unauthenticated inference + no rate limit → cost-exhaustion/ llmjacking; one proof request,
  impact from metering evidence.
- Admin UI default credentials + model registry → supply-chain path via model replacement; see
  model-supply-chain pack where present.
- Forgotten staging AI service + production keys in config → pivot to production data; keys
  are reported by class, never used.
- Prompt/log UI exposure + sensitive prompts → data disclosure and recon for social
  engineering; see `pack-deepfake-social-engineering` process controls.
- Exposed gateway origin + key-required front door → auth bypass by path divergence; both
  transcripts required.

Chain discipline: final impact stated at capability class proven; downstream exploitation is
argued from documented capability, never performed against data, tools, or credentials.

## 10. Remediation & retest verification

Expected fix shapes:

- Authentication on every capability route (inference, data, admin, write), authorization per
  tenant/namespace, invalid tokens rejected.
- Network closure: bind to localhost/private interface, security groups deny public ingress,
  origin reachable only via gateway, admin UIs behind SSO/VPN.
- Remove or inventory forgotten instances; asset inventory includes AI services with owner and
  intended audience; continuous external exposure monitoring for AI-service fingerprints in
  own ranges.
- Rate limits, quotas, and cost alarms on inference; per-key budgets so a leaked key cannot
  become unbounded spend.
- Vector DB: auth required, tenant isolation, metadata minimization (source text not stored
  where embeddings suffice), audit logging.
- Agent runtimes: authenticated task submission, tool allowlists, sandboxed execution, no
  ambient credentials.
- Rotate any keys that were reachable through the exposed service; review logs for prior
  unauthenticated use before closing.

Retest: anonymous fingerprint now challenged or unreachable; invalid token rejected on each
route class; front-door and back-door agree; legitimate authenticated inference/query still
works with test tenant; counts/listings no longer anonymous. Record which paths were retested
vs assumed fixed, and confirm log review for prior abuse was done.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: service instance × capability class (fingerprint, read/ list, inference, data
query, write/admin, agent/tool) × network path (gateway, origin, alternate host). Template
duplicates listed, not double-counted as coverage.

States:

- `confirmed`: proof packet complete for that capability class.
- `reachable-only`: service answers; auth/capability checks incomplete.
- `negative`: service up, anonymous and invalid-token requests rejected on all capability
  classes and paths tested.
- `ceiling-parked`: capability suspected but proof would exceed the agreed ceiling; name the
  ceiling and what owner-side evidence would resolve it.
- `parked-policy`: default-credential or inference proof excluded by program rules; cite rule.
- `ownership-unresolved`: service found, owner/audience unconfirmed; not tested further until
  attributed.
- `untested`: inventoried, workflow not run.
- `out-of-scope`: excluded asset; cite scope record.

Coverage summary: counts per state and services never fingerprinted. "AI exposure covered"
requires every inventoried AI service checked anonymous + invalid-token on each capability
class and path, or explicitly parked; one locked gateway does not cover its origin.
