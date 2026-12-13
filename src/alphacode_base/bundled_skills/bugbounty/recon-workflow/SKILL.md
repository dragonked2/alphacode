---
name: recon-workflow
description: Phased recon pipeline — scope contract, organization mapping, passive asset discovery (certificate transparency, passive DNS, Wayback), DNS interrogation, live-host triage, leaked code and document metadata, API surface mapping, entity graph with provenance and scope verdicts, continuous diffing and monitoring. Use to plan or run reconnaissance for any bug-bounty target; pairs with recon, recon-deep, recon-js for technique detail.
---

# RECON WORKFLOW — EIGHT PHASES, ONE ENTITY GRAPH

Recon quality caps the whole hunt: endpoints never found are endpoints
never tested. Run the phases in order; passive before active; nothing
touches the target until its scope verdict says "in". Technique detail
lives in `recon` (fingerprint/enumerate), `recon-deep` (CT, historical
URLs, JS archaeology), `recon-js` (bundles). This skill is the pipeline
that orders them and the record shape that makes coverage auditable.

## THE RECORD — EVERY ASSET IS A TYPED ENTITY

Keep one inventory per program. Every row carries:

```
value        domain / host / IP / URL / tech / org name
type         what kind of entity it is
source       which phase and dataset produced it
first_seen / last_seen   UTC timestamps
confidence   corroborated by N independent sources, or single-source
scope        in / out / unknown   (unknown = record-only, never probe)
signal       why it matters (non-prod name, admin title, dangling CNAME…)
```

Modules read one entity type and emit another (host → cert SANs → new
hosts → resolve → probe). Loop until a full pass adds nothing new.
A pile of hostnames without provenance is not recon output; a
prioritized, scope-verdicted inventory is.

## PHASE 0 — SCOPE CONTRACT (before any query)

Parse the program into machine-checkable rules: apex domains, wildcard
patterns, explicit exclusions, IP ranges, included apps, prohibitions
(no automated scanning, no origin-IP testing, rate caps, banned
techniques). Seed entities: apexes, legal/product names, public code
orgs, ASN if known. Every later phase filters through this contract.
Subsidiary or vendor discoveries are *candidates for scope
clarification*, never targets by inference.

## PHASE 1 — ORGANIZATION MAPPING (passive, zero target contact)

Know what the company is before enumerating what it runs.

- Subsidiaries/acquisitions: corporate registries; for US public
  companies the subsidiary exhibit in annual filings is a
  legally-attested entity list. Acquired/regional arms run forgotten,
  independently-managed infrastructure.
- Job postings are the richest stack leak: requirements copy-paste
  reveals cloud, IdP/SSO, CI/CD, internal tool names, and legacy
  versions being migrated *from*. Record each technology as a
  fingerprinting hypothesis to confirm later, not as fact.
- Team structure from public role listings: infer stack keywords and
  developer handles that may lead to public code (Phase 5). Stop
  there — no personal dossiers, no contacting employees, ever.

Signals: subsidiary with its own domain; posting naming a legacy
stack; new product name likely to own a subdomain estate.

## PHASE 2 — PASSIVE ASSET DISCOVERY (third-party data only)

Merge many weak sources; dedupe; keep provenance per row.

- **Certificate transparency**: query CT logs (crt.sh JSON) for
  `%.<apex>`; staging/VPN/dashboard names leak at cert issuance.
  Monitor for *new* certs — a fresh hostname is often a fresh,
  unhardened deployment. Strip wildcards, normalize case.
- **Passive DNS / aggregators**: multi-source passive enumeration;
  cross-source agreement raises confidence, single-source stale names
  get flagged, not trusted.
- **Search dorking** across ≥2 engines (indexes differ): subdomain
  exclusion queries, environment keywords (dev/staging/test/beta/qa),
  exposed-file extensions, directory listings. Results are leads —
  indexes are stale by design.
- **Wayback CDX**: one query per apex (collapse by URL key) yields the
  historical URL corpus — dead endpoints, old API versions, forgotten
  file types. Feeds Phase 6; often higher-yield than live crawling.
- **Scan datasets** (Shodan/Censys): query by org/netblock, or best,
  by certificate (subject CN / serial / fingerprint pivot) to find
  hosts serving the target's cert outside the CDN. Read banners from
  the dataset instead of scanning.
- **ASN/IP space**: only meaningful with an owned ASN; for
  cloud-hosted targets it tells you the provider and that IP-range
  scanning is almost certainly out of scope.

## PHASE 3 — DNS INTERROGATION (light-touch, resolver-mediated)

- Full record set per apex (A/AAAA/CNAME/MX/NS/TXT/SOA/CAA/SRV).
  **TXT records are a vendor inventory**: SPF includes enumerate mail
  senders; verification strings enumerate SaaS in use. Each vendor is
  an SSO/federation edge and a fingerprinting lead.
- **Wildcard detection before trusting resolution**: resolve a random
  nonsense label; if it answers, mark the zone wildcarded and filter
  catch-alls from every later list, or asset counts are poisoned.
- **Dangling CNAME audit**: CNAMEs to deprovisioned SaaS/cloud
  resources are takeover candidates (→ hunt-subdomain-takeover).
  Verify unclaimed + in-scope; report-only proof unless the program
  explicitly authorizes claiming.
- Compare answers across public resolvers; inconsistency hints at
  split-horizon DNS or stale delegations.
- Zone-transfer (AXFR) attempt is *active*: only where program rules
  permit active DNS testing. Success is itself the finding.

## PHASE 4 — LIVE-HOST TRIAGE & FINGERPRINTING (first active contact)

Minimal and rate-aware. Bulk-resolve, then HTTP-probe: status, title,
redirect chain, server/tech fingerprints, TLS SANs (SANs reveal
sibling hostnames — feed back into Phase 2). Fingerprint WAF/CDN:
behind an edge, headers are partially masked, cached responses make
dead origins look alive, and the IP you see is anycast, not origin.

Origin exposure (historical DNS, MX hosts, cert-indexed IPs) is a
finding to *report*; connecting to a discovered origin is active
testing of a possibly out-of-scope asset — only if the program
explicitly includes origin/direct-IP testing.

Prioritize by signal, not count: non-prod naming, admin/ops titles
(CI, dashboards, wiki, VPN, IdP), 401/403 (something real behind
auth), old version banners, hosts whose tech differs from the fleet
norm. A 403 staging box beats 200 marketing pages.

## PHASE 5 — LEAKED CODE, SECRETS, DOCUMENTS (public sources only)

- Code-host search for apex domains, internal hostnames from Phase 2,
  distinctive error strings, org/product names; check developer
  handles from Phase 1 for personal repos containing work code.
- Document metadata: public PDFs/Office files from the estate;
  batch-extract author (→ username conventions), creator/producer
  (→ software versions), embedded internal paths/hostnames. Check
  PDFs for overlay redactions with extractable text underneath — a
  reportable disclosure class.
- Community leakage: public help-desk/forum posts paste configs and
  hostnames; deleted posts survive in mirrors.
- **Boundaries**: a leaked secret is reported by type/location with
  minimal proof, never used to authenticate. Breach exposure is an
  existence-level signal; downloading dumps or testing leaked
  credentials is unauthorized access, not recon.

## PHASE 6 — APPLICATION & API SURFACE MAPPING

- Historical corpus first: mine Phase 2 URLs for parameters, API
  versions, admin paths before crawling live. Diff historical vs
  live — removed-but-still-responding endpoints are prime targets.
- With a test account, record all XHR/fetch traffic: undocumented
  routes and over-broad JSON fields (roles, internal IDs, flags the
  UI hides) define the real surface. Export requests into httpflow
  sessions so exploration is reproducible.
- GraphQL introspection, when it answers, enumerates types/fields/
  mutations including admin and deprecated ones — map fully before
  testing (→ hunt-graphql).
- Note list-endpoint pagination and ID schemes (sequential vs UUID);
  that metadata prioritizes authorization testing later. Recon
  records shape; exploitation is a separate scoped phase.

## PHASE 7 — AUTOMATION, DIFFING, EVIDENCE

Pipeline shape: scope-validate → passive ingestion → merge/dedupe
with provenance → wildcard filter → bulk resolve → dangling-CNAME
check → HTTP probe + fingerprint → URL corpus → (only if permitted)
content discovery and template checks → structured inventory, one
workspace per program.

- **Diffing is the point**: re-run passive phases on a schedule;
  alert on new CT hostnames, new Wayback URLs, cert changes,
  new job-posting tech. Recon is a subscription, not an event —
  the newest asset is usually the softest. Only where the program
  permits ongoing monitoring.
- Concurrency with manners: bounded parallelism, per-host rate caps,
  jitter for limit compliance. Respect 429s with backoff; a
  CAPTCHA/block is a stop signal, not a puzzle to defeat.
- False-positive discipline: status code alone proves nothing —
  SPAs and catch-alls return 200 for everything. Validate with body
  markers, redirect targets, and negative controls (known-nonexistent
  host/path) before trusting any detector.
- Evidence: artifacts with UTC timestamps and hashes; keep the
  source chain so a finding shows *how* it was found in-scope.
  Before reporting, run competing hypotheses: really theirs, really
  in scope, really exposed — what else explains the signal?

## SCOPE-SAFETY BOUNDARIES (hard rules)

1. Passive before active; scope verdict before packets. Unknown =
   record-only.
2. No people-targeting: org structure, roles, stack keywords, public
   code handles only. No personal contact data, dossiers, facial
   recognition, geolocation, sock puppets, pretexting.
3. Leaked credentials are never used or tested. Report exposure,
   redacted.
4. No evasion tradecraft: no proxy/Tor rotation to defeat limits, no
   CAPTCHA solving, no fingerprint spoofing. Blocked = slow or stop.
5. Active techniques (AXFR, port scan, directory brute-force,
   template scanning, origin connection, mobile instrumentation)
   each check program rules first.
6. Third-party assets (TXT vendors, co-hosted domains, out-of-scope
   subsidiaries) are context, not targets.
7. Data minimization: asset metadata and redacted evidence, never
   personal data or secret values.

## HANDOFF

Recon is done when: inventory rows all carry scope verdicts; live
hosts are fingerprinted and signal-ranked; historical-vs-live diff
is computed; API surface is mapped from traffic, not UI; and the
coverage checklist (wstg-coverage INFO rows) can be filled from the
inventory without guessing. Then hunt by signal rank, and keep the
diff loop running behind the hunt.
