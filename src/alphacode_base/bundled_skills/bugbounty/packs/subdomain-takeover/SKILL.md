---
name: pack-subdomain-takeover
description: Decision layer for subdomain takeover — dangling-record taxonomy, claimability proof with inert canaries, trust-impact calibration and safe release.
---

# PACK: SUBDOMAIN TAKEOVER (DECISION LAYER)

This pack decides *whether a dangling DNS record is claimable, and
what controlling the name is worth*. `hunt-subdomain-takeover` holds
platform fingerprints and claim mechanics; this pack is the
adjudication layer between "CNAME points nowhere" and a finding.
A dangling record is inventory. A claimable name serving your inert
canary under the target's domain is a finding. The distance between
those two states is where false positives live.

## 1. Scope & safety gate

- Confirm the program includes subdomain takeover and whether
  *claiming* is permitted or proof must stop at dangling evidence.
  Some programs want the claim demonstrated; others forbid it.
  The program's answer defines your proof ceiling.
- If claiming: serve only an inert canary — a plain text marker
  identifying the test, no branding imitation, no login forms, no
  cookie collection, no script. The canary proves control; anything
  more impersonates the target.
- Claim only the exact name in scope, on the provider the record
  already points to. Do not register adjacent names, do not claim
  names belonging to other organisations that share the provider.
- Plan release before claiming: how the canary comes down, whether
  you delete the provider resource after reporting or hold it until
  the program confirms DNS cleanup. Holding a claimed name hostage
  to a bounty decision is not research; agree the handover in the
  report.
- DNS probing stays passive/light: resolve records, fetch the
  dangling name once to fingerprint. No zone-transfer attempts or
  enumeration beyond program-permitted recon.
- Email-related records (MX, SPF includes) and verification TXT
  records have their own impact rules; do not send mail from a
  claimed name or complete third-party verifications in the
  target's identity.
- Gate record: name, record chain, provider, program claim policy,
  canary text, release plan.

## 2. Threat model & invariant

The invariant: **every name under the target's domain must resolve
to infrastructure the target controls, or not resolve at all.**
Dangling records break it by delegating trust to a name anyone can
register.

Taxonomy — classify the dangle before judging claimability:

| Type | Shape | Claim question |
|---|---|---|
| CNAME → SaaS tenant | `x.target.com → x.provider.com`, tenant deleted | Can anyone re-register that tenant name? |
| CNAME → cloud hostname | ELB/Azure/CloudFront-style target gone | Is the hostname re-creatable by others? |
| NS delegation | Subzone delegated to provider, zone deleted | Can the zone be re-created under your account? |
| A/AAAA → released IP | Address returned to cloud pool | Can the address be re-acquired? (usually weak) |
| MX → dead mail host | Mail routed to unclaimed service | Can mail for the domain be received? |
| TXT/verification residue | Stale verification tokens | Usually informational, not takeover |

Claimability is a provider-policy question, not a DNS question.
Decisive factors: tenant-name uniqueness scope (global vs regional
vs per-account), whether the provider requires domain-ownership
verification (TXT challenge) before serving a custom domain,
whether deleted names enter a quarantine/reserved period, and
whether the provider now auto-protects dangling custom domains.
Fingerprint matches from `hunt-subdomain-takeover` are hypotheses;
the provider's current claim flow is the fact.

Trust-impact model — what control of the name buys, in ascending
order: content under a trusted domain (phishing-shaped, never
demonstrated as such), cookie scope (cookies set for the parent
domain may be readable/settable from the subdomain depending on
attributes), CORS/origin trust if the API trusts subdomains,
OAuth redirect allowlists matching subdomains, CSP allowlists,
email receipt for MX dangles, and internal-network naming
confusion. Each impact needs its own evidence; none is automatic
from control alone.

Threat model: an unauthenticated attacker registers the dangling
tenant/zone and inherits the trust browsers, users, and the
target's own systems place in the subdomain.

## 3. Surface inventory (where it hides, signals)

Inventory names and their record chains. For each: full CNAME/NS
chain, terminal provider, HTTP fingerprint, claimability notes.

- **Marketing/campaign names:** landing pages, event sites,
  microsites on page builders — created fast, deleted faster.
- **Support/docs/status:** helpdesk, documentation, status-page
  SaaS tenants after vendor migrations.
- **Dev/staging leftovers:** preview environments, CI artifacts,
  per-branch deployments pointing at ephemeral cloud hostnames.
- **Regional/language variants:** `de.`, `fr.`, `shop.` tenants
  on commerce/localisation platforms.
- **Email infrastructure:** MX to dead providers, DKIM selector
  CNAMEs to deleted sending services, tracking subdomains.
- **Verification residue:** TXT records for services no longer
  used; CNAMEs for domain-validation that outlived the service.
- **Acquired-company domains:** subdomains of acquired brands
  still in scope, pointing at the acquiree's old vendors.
- **Wildcard interactions:** wildcard DNS masking dangles (every
  name resolves) or creating false dangles; establish whether a
  wildcard exists before trusting resolution results.

Signals: provider "not found / no such app / unclaimed" error
pages, NXDOMAIN at the end of a CNAME chain, TLS certificates
expired or mismatched for the name, HTTP 404/502/503 with provider
branding, and records whose terminal hostname follows a tenant
naming pattern. Signals prioritise; they never conclude.

Sources within program rules: certificate transparency, passive
DNS, the target's own sitemap/docs, previously reported scope
lists. Enumeration depth follows the program's recon policy.

## 4. Detection workflow (ordered experiments, controls)

1. **Record-chain capture.** Resolve the name fully: each CNAME
   hop, terminal A/AAAA/NS/MX, TTLs, authoritative servers.
   Save raw resolver output with timestamps — DNS is the primary
   evidence and it changes.
2. **Wildcard control.** Resolve a random nonexistent sibling
   name. If it also resolves, wildcard DNS is confounding every
   result; adjust method (compare record chains, not existence).
3. **HTTP fingerprint.** One fetch of the dangling name (http and
   https), recording status, provider error body, TLS state.
   Match against known provider fingerprints as hypothesis.
4. **Provider claimability research.** From provider docs/flow:
   tenant naming, verification requirements, quarantine policy.
   Decide claimable / verification-blocked / reserved before
   creating any account or resource.
5. **Claim (only if permitted).** Register the exact tenant/zone
   name, attach the custom domain if the flow requires it, serve
   the inert canary. No branding, no forms, no script, no mail.
6. **Control verification.** Fetch the name from a clean client:
   canary served under the target subdomain, DNS chain unchanged.
   Capture headers, TLS certificate presented (provider-issued
   cert for the name is strong control evidence), timestamps.
7. **Trust-impact checks (bounded, own-account).** Where relevant
   and permitted: does the main app set parent-domain cookies
   (observe your own session cookie attributes — do not harvest
   anything), does CORS trust subdomains (synthetic Origin probe
   per `pack-cors`), do OAuth redirect rules match subdomains
   (your own account flow only). Each is a separate evidence item.
8. **Negative controls.** A sibling name pointing at a live
   tenant serves real content; a name with no record does not
   resolve. Controls validate your fingerprint reading.
9. **Release/handover.** Per gate plan: remove canary, delete or
   hold the provider resource as agreed, confirm the name's
   state afterwards, and state in the report what the program
   must do (remove DNS record first, then the claim is moot).

Decision points: provider requires TXT verification you cannot
complete — not claimable; report as dangling-record hardening if
the program values it, labelled unclaimable. Claim succeeds but
custom-domain serving requires verification — partial control;
report exactly which step blocked. Name resolves via wildcard
to a generic page — no dangle; close the row.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are DNS observations and one inert canary; platform claim
mechanics live in `hunt-subdomain-takeover`.

- **Resolution probes:** full record-chain lookups with TTLs,
  from a public resolver, timestamped.
- **Wildcard controls:** random sibling-name resolution.
- **Fingerprint fetches:** single HTTP/HTTPS fetch of the
  dangling name, provider error captured.
- **Claim canary:** inert text marker page under the claimed
  name, uniquely worded for attribution.
- **TLS observation:** certificate presented for the name before
  and after claim.
- **Cookie-scope observation:** your own session cookie Domain
  attributes from the main application (read-only).
- **Origin-trust probe:** synthetic subdomain Origin against the
  API per `pack-cors`, header-level only.
- **MX dangle observation:** record chain and provider state;
  no mail sent or received in the target's identity.

Excluded: phishing-shaped content, credential forms, cookie
harvesting scripts, mail impersonation, completing third-party
domain verifications as the target, and claiming names outside
the program's scope or provider path.

## 6. Proof packet (exact artifacts required to claim)

- Name and full record chain with TTLs, resolver, timestamps.
- Wildcard control result.
- Provider fingerprint evidence (error body/status) and
  claimability analysis: naming scope, verification policy.
- If claimed: provider resource proof (tenant/zone name),
  canary fetch under the target subdomain from a clean client,
  headers and TLS certificate details, claim timestamp.
- If not claimed (program forbids or verification blocks):
  explicit statement of the proof ceiling reached and why —
  dangling-but-unproven vs verification-blocked vs reserved.
- Trust-impact evidence items, each separated: cookie Domain
  scope, CORS subdomain trust, OAuth redirect matching — or
  explicit "not tested / not present" per item.
- Release/handover record: canary removed, resource deleted or
  held per agreement, residual state of the name.
- Remediation ask: remove the DNS record (primary), reclaim
  the tenant if the service is still wanted (secondary).

A fingerprint screenshot alone is a lead. Record chain +
claimability + canary control is the finding; record chain +
proven verification block is a hardening note, labelled so.

## 7. False-positive guards

- **Provider verification walls.** Many platforms now require
  TXT/domain verification before serving a custom domain;
  dangling CNAME plus verification wall = unclaimable today.
- **Reserved/quarantined names.** Deleted tenants may be held
  for the original owner; fingerprint says "not found", policy
  says "not available". Check before claiming severity.
- **Wildcard DNS mirages.** Everything resolves, nothing is
  dangling; or the wildcard itself points at a provider —
  different finding, different proof.
- **Internal-only names.** Split-horizon DNS: the name dangles
  publicly but is live internally (or vice versa). Public
  claimability still matters if the record delegates publicly;
  establish which view you measured.
- **CDN anycast hostnames.** Terminal hostnames that look dead
  but belong to a CDN pool are not tenant-claimable.
- **A-record dangles.** Released cloud IPs are rarely
  re-acquirable on demand; claimability is usually theoretical.
  Price accordingly or close.
- **Stale TXT residue.** Old verification tokens are hygiene,
  not takeover, absent a service that trusts them for control.
- **Already-claimed by a third party.** Canary-equivalent
  content you did not place means someone else holds it:
  report urgently as observed, do not interact further.

## 8. Severity & impact calibration

Severity = claimability × trust inheritance × name sensitivity:

- **Claimed and canary-serving, generic marketing name:** medium
  baseline — trusted-domain content control.
- **Name implies auth/support/billing** (`login.`, `support.`,
  `billing.`, `secure.` shapes): high; user trust is the asset.
- **Parent-domain cookie scope evidenced:** raises a band;
  session-cookie exposure argued from attributes, not harvested.
- **CORS subdomain trust or OAuth redirect matching evidenced:**
  high; the chain to account data is demonstrated at header/
  flow level with your own account.
- **NS delegation takeover:** high — full subzone control,
  including mail and further subdomains.
- **MX dangle with claimable mail service:** medium-high;
  password-reset mail receipt is the argued impact, never
  demonstrated by intercepting real mail.
- **Dangling but verification-blocked/reserved:** low/
  informational hardening.
- **A-record theoretical dangle:** low at most.

Discounts: obscure name with no user traffic, HSTS/preload
limiting some abuse shapes (content control remains), provider
verification partially mitigating, short record TTL enabling
fast remediation. Never price phishing or account takeover as
demonstrated impact; price the trust control you proved.

## 9. Chaining

- Takeover + CORS subdomain trust: claimed origin reads
  credentialed API data; `pack-cors` proves the read with your
  account, this pack proves the position. Do not actually
  serve a PoC from the claimed name against real sessions —
  header-level trust evidence plus canary control suffices.
- Takeover + cookie scope: parent-domain cookies settable/
  readable from the subdomain; attribute evidence only.
- Takeover + OAuth redirect allowlist: subdomain-matching
  redirect rules; your own account flow demonstrates matching,
  no codes harvested.
- Takeover + email (MX/DKIM): mail receipt or signing-shaped
  trust; argued impact, no mail sent/received as the target.
- Takeover as CSP/allowlist bypass: script/content source
  trust inherited; configuration evidence, not live script.
- Chain rule: control of the name is the root link; every
  trust inheritance needs its own evidence item in the packet.

## 10. Remediation & retest verification

Fixes that close takeover risk:

1. Remove dangling DNS records — the primary fix, effective
   regardless of provider policy.
2. Deprovisioning order enforced: DNS record removed *before*
   the SaaS tenant/zone is deleted, in runbooks and automation.
3. Reclaim and park names that must remain (defensive tenant
   registration) where records cannot be removed immediately.
4. Continuous dangling-record monitoring: inventory names,
   alert on terminal-provider errors and NXDOMAIN chain ends.
5. Narrow trust inheritance: host-only cookies, exact-origin
   CORS allowlists, exact redirect URIs — so a future dangle
   inherits less.

Non-fixes: pointing the record at a different unclaimed tenant,
relying on provider verification as the sole control, removing
the web record while NS/MX dangles remain.

Retest: re-resolve the full chain, confirm the record is gone
or points at target-controlled infrastructure, fetch the name,
and verify the canary no longer serves. Check sibling names
from the same deprovisioning event. Pass = name does not
resolve to claimable infrastructure, and the claimed resource
is released per the handover record.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Name + record chain captured | Fingerprint/claimability judged |
| `live` | Resolves to target-controlled service | Closed |
| `dangling-unproven` | Fingerprint suggests dangle | Claimability research done |
| `verification-blocked` | Provider wall/quarantine evidenced | Hardening note filed or closed |
| `claimable` | Provider flow allows claim, not yet claimed | Claim per program policy |
| `confirmed` | Canary serving under target name | Report + handover |
| `third-party-held` | Unknown content already serving | Urgent report, no interaction |
| `blocked-scope` | Name/provider excluded by program | Scope changes |
| `not-applicable` | Wildcard/internal-only, no delegation | — |

Rules: one row per name; `dangling-unproven` is never reported
as takeover; every `confirmed` row carries release status until
handover completes; re-check rows after vendor migrations,
which manufacture fresh dangles.
