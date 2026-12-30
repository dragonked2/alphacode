---
name: pack-ssrf
description: Decision pack for SSRF — fetcher inventory, oracle discipline, metadata restraint, blind-vs-full calibration and ledger states above hunt-ssrf.
---

# Pack: Server-Side Request Forgery (SSRF)

This pack is the decision layer. `hunt-ssrf` and `hunt-ssrf-advanced` own
bypass technique and parser differentials; this file owns when a fetch
becomes a finding, how much internal reach must be shown, and where
testing must stop. Load both. Restraint rules here override technique
there.

Decision summary:

| Question | Answer rule |
|---|---|
| Server fetched my URL — finding? | Only if destination control violates policy. |
| Blind callback enough? | Proves fetch, not internal reach. Severity follows reach. |
| Metadata endpoint reached? | Stop. Reachability is proof; do not harvest credentials. |
| Open redirect on target host? | Chain component, not SSRF by itself. |
| DNS rebinding needed? | Only after allowlist/validation shape is understood. |

## 1. Scope & safety gate

- The callback listener, canary hosts, and any redirector you use must be
  infrastructure you control, with unique per-test tokens so hits are
  attributable.
- Internal targets: proving reachability of a metadata or internal
  service is the ceiling. Do not read cloud credentials, do not use any
  token a response happens to contain, do not call internal admin APIs
  with side effects. If a response contains secrets, stop, record that
  the class of data was exposed without copying values into notes
  beyond what triage minimally needs, and report promptly.
- No port scanning of internal ranges. A small, named set of
  well-known internal endpoints to establish reach class is testing;
  sweeping is reconnaissance against infrastructure you do not own.
- Respect program rules that explicitly exclude SSRF-to-metadata or
  require stopping at DNS interaction; those cells become parked.
- Avoid fetchers that trigger real-world effects: webhook testers that
  notify third parties, importers that email people, previewers that
  post publicly. Use your own endpoints as destinations.
- Rate: fetchers often have queues and retries; one probe, wait for the
  oracle, no parallel floods. Timeouts you induce are load on the target.
- Scheme probes (`file:`, `gopher:`, dict-style) only where program
  rules permit and only to canary-equivalent targets; local file read
  beyond a harmless well-known marker is out of method.

Gate output: permitted destination classes, metadata rule for this
program, listener identity, stop conditions acknowledged.

## 2. Threat model & invariant

Invariant: when the server fetches a user-influenced destination, it
enforces an explicit destination policy — scheme, host, port, resolved
IP class, redirect chain — at fetch time, on the address actually
connected to, from a network position that cannot reach internal
services or cloud metadata.

Failure shapes:

- Full SSRF: response body returned; internal content readable.
- Blind SSRF: no body, but timing/status/oracle or out-of-band callback
  proves the fetch occurred.
- Semi-blind: status code, size, or error class leaks reachability.
- Partial control: user controls path/query on a fixed host (path-only
  SSRF) — impact depends on what that host serves and whether traversal
  or redirect escapes it.
- Header/method control: user influences headers or method of the
  server's request, enabling internal API calls even to fixed hosts.
- Redirect-following: validated URL redirects to internal; validation
  checked only the first hop.
- DNS rebinding / TOCTOU: validation resolves public, fetch resolves
  internal; or resolution differs between checker and fetcher.
- Parser differential: validator and fetcher disagree on host parsing
  (userinfo, fragments, encodings, 0x/decimal IPs, trailing dots).
- Second-order fetch: stored URL fetched later by worker, cron,
  preview generator, or notification pipeline with different policy.

Attacker model: user who can supply a URL (or URL fragment) to a
feature, seeking the server's network position: cloud metadata,
internal admin panels, localhost services, other tenants' internal
endpoints, or cloud-provider APIs reachable only from inside.

## 3. Surface inventory (where it hides, signals)

Inventory fetchers, not parameters. For each: who triggers, sync or
async, response visibility, policy claimed, network position if known.

Fetcher surfaces:

- URL import, link preview/unfurl, oEmbed, RSS/feed readers.
- Image/avatar fetch-by-URL, PDF/screenshot renderers, HTML-to-image.
- Webhooks: creation test, delivery, retry, "send test event".
- Integrations: connect-by-URL, health checks, uptime monitors.
- File import from URL, cloud-drive pickers, migration tools.
- XML/SVG processors resolving external entities or references (XXE
  sibling; classify by root cause, prove by fetch).
- SSO/OIDC discovery, JWKS fetch, SAML metadata import (see packs
  `pack-oauth`, `pack-jwt` for the auth-side claim).
- Package/plugin registries, theme/template fetch, update checkers.
- Email rendering fetching remote images server-side; calendar invite
  URL fetching; chat link unfurlers in bots.
- Proxy endpoints, image resizers, CORS proxies, translation proxies.
- Analytics/callback URLs, postback URLs, "notify URL" in payments.

Signals: URL-shaped fields, `callback`, `webhook`, `import`, `preview`,
`fetch`, `proxy`, `redirect` parameters; features that work with your
listener immediately; error messages naming resolver/fetcher libraries;
async jobs whose results appear later with fetched content embedded.
Also note negative signals: allowlisted integration hosts, signed
destination URLs — these shape which bypass family is even relevant.

## 4. Detection workflow (ordered experiments, controls)

1. Baseline fetch: your listener URL with unique token. Record whether
   hit arrived, source characteristics, user-agent, timing, redirects
   followed, response visibility in product.
2. Policy probes: scheme variations, non-standard ports on your host,
   redirect from your host to a second listener path. Establish what
   the fetcher willingly does before testing what it forbids.
3. Denial shape: a destination the policy should refuse (per program
   rules, e.g. loopback literal). Record error/status/timing — the
   negative control every later result is compared against.
4. Internal reach class tests, minimal set: loopback, link-local
   metadata address, private-range literal — one probe each, stop at
   first proof of class. No credential retrieval, no scanning.
5. Redirect chain: your URL redirecting to the internal target; tests
   whether validation re-runs per hop.
6. Parser differentials: only if a validator exists and blocks the
   direct form; one family at a time, each against the denial control.
7. DNS behaviour: hostname you control resolving public, then — only if
   rebinding is in method and needed — controlled re-resolution to
   internal, with TTL evidence. Often parked; say so.
8. Blind oracle calibration: known-open vs known-closed destinations on
   your infrastructure to prove timing/status oracle reliability before
   interpreting internal results.
9. Second-order check: stored URL fetched by worker later; confirm with
   fresh token and timestamp correlation.

Controls: token uniqueness per probe (retries and prefetchers create
noise); listener distinguishes fetcher hits from your own browser;
baseline re-run after any "blocked" verdict to prove the fetcher still
works at all. A timeout alone is not a verdict — it is a parked cell
until the oracle is calibrated.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by policy question; concrete bypass strings live in
`hunt-ssrf` / `hunt-ssrf-advanced`.

- Destination canaries: listener URLs with per-probe tokens, varied
  scheme/port/path to map fetcher willingness.
- Literal internal classes: loopback forms, private ranges, link-local
  metadata address — reachability only, one per class.
- Encoding/parser variants: alternate IP notations, userinfo confusion,
  fragment/authority tricks, trailing-dot hosts, Unicode homographs in
  hostnames you control — aimed at validator/fetcher disagreement.
- Redirectors: single-hop and multi-hop from your host to internal
  class targets; scheme-downgrade redirects.
- DNS canaries: subdomains encoding probe id, controlled resolution,
  rebinding sequences where permitted.
- Header/method probes: canary header values observed at your listener;
  method override fields; internal-API-shaped paths only on your host
  to prove request shaping, never against real internal services.
- Stored/second-order canaries: URLs planted in profile/integration
  fields, watched for delayed fetches with fresh tokens.
- Response-visibility probes: unique content served by your host,
  checked for reflection in product UI, errors, exports, previews.

Forbidden in this pack: credential harvesting from metadata, calling
internal state-changing endpoints, internal port sweeps, using SSRF to
reach third-party systems, amplifying through webhook retry storms.
Proof is reach class, not exploitation of what was reached.

## 6. Proof packet (exact artifacts required to claim)

- Fetcher identification: feature, endpoint, parameter, sync/async,
  account role required.
- Baseline: listener log line with token, timestamp, source, user-agent
  for the benign fetch; product-side result if visible.
- Denial control: the refused-destination response shape, or a statement
  that no validation exists (direct internal fetch succeeded first try).
- Attack transcript: exact submitted URL, product response, and oracle
  evidence — returned body excerpt (redacted), status/size differential
  against calibrated controls, or listener/DNS log for blind cases.
- Reach class statement: loopback / private / metadata / arbitrary
  external, and which classes were not tested and why.
- Redirect/parser evidence where the bypass is the story: both hops,
  validator verdict vs fetcher behaviour.
- Restraint note: what you deliberately did not do (no credentials
  read, no internal API called) — triage trusts bounded claims.
- Reproduction: fresh token, second run, same result; async cases with
  timestamps tying submission to fetch.

A callback alone supports "server fetches attacker URL". Internal
reach claims need internal-class evidence; metadata claims need
metadata-class evidence. Do not let severity language outrun the class
actually proven.

## 7. False-positive guards (look-alikes and how to kill them)

- Intended fetch feature: link preview fetching public URLs is the
  product working. Kill: policy violation must be shown — internal
  reach, forbidden scheme/port, or header injection.
- Client-side fetch mistaken for server-side: your browser fetched the
  canary. Kill: listener source/UA analysis, fetch with browser closed,
  async job correlation.
- Prefetchers, security scanners, and email gateways hitting your URL.
  Kill: token design, timing, UA, and a control URL never submitted.
- Open redirector on an allowlisted host used as "SSRF". Kill: that is
  a chain; prove the fetcher followed it somewhere forbidden.
- Error-message reflection: URL echoed in error is not a fetch. Kill:
  listener/DNS evidence required for fetch claims.
- Timing noise: slow external fetch vs blocked internal. Kill:
  calibrated oracle with known-open/known-closed controls, repeated.
- Validator blocks literal IP but hostname resolution was never tested.
  That is incomplete, not negative; ledger must say which forms ran.
- Metadata reachable but returns 403/IMDSv2-token-required. Kill:
  reachability with hardened metadata is lower severity; report the
  actual response class, not the textbook worst case.
- SSRF in a sandbox/isolated fetcher with no internal route. Kill:
  reach-class tests decide; isolated fetchers are often by design.
- Duplicate across features sharing one fetcher service. Kill: root
  cause dedup — one report, multiple entry points listed.

## 8. Severity & impact calibration

- Critical: full SSRF to cloud metadata with credential exposure
  possible (proven reach, credentials not harvested), or to internal
  admin APIs with response visibility.
- High: blind/semi-blind metadata or internal reach with reliable
  oracle; full SSRF to private-range services; header/method control
  enabling internal API interaction.
- Medium: blind SSRF to internal classes with weak oracle; path-only
  control escaping to sensitive paths on internal host; redirect-based
  internal reach requiring attacker host (still real, delivery noted).
- Low: arbitrary external fetch where policy intended allowlist but no
  internal reach shown; DNS-only interaction; fetch of forbidden ports
  on public hosts.
- Informative/none: intended public fetching, isolated fetcher with no
  internal route, metadata hardened and unreachable beyond 403 with no
  other internal class reachable.

Modifiers: authentication required vs anonymous trigger; async stored
fetch (persistence) vs one-shot; response visibility; cloud environment
evidence vs assumption — never claim cloud metadata impact on a target
with no cloud signals beyond the address responding. IMDSv2 or
equivalent hardening caps metadata severity; other internal services
may still carry the rating.

## 9. Chaining (what it combines with)

- SSRF + metadata reach → cloud credential exposure path; claim the
  path, do not walk it.
- Open redirect on allowlisted host + allowlist-validated fetcher →
  internal reach; both links proven.
- IDOR on webhook/integration config + SSRF fetcher → attacker aims a
  victim tenant's fetcher; see `pack-idor`.
- XXE/SVG external entity + fetcher policy → same reach, XML root
  cause; one report, correct class.
- SSRF to internal service with known unauthenticated admin API →
  impact argument from the service's documented surface, not from
  calling it.
- DNS rebinding + browser-side fetch → intranet access via victim
  browser; different threat model, label it client-side.
- Stored URL + worker fetch + preview rendering → stored SSRF with
  content reflection; persistence raises severity.
- GraphQL resolver fetching user URL → entry point only; proof follows
  this pack (`pack-graphql` for discovery).

Chain discipline: final impact stated at the level proven on fixtures
and canaries; internal-service exploitation is argued, never performed.

## 10. Remediation & retest verification

Expected fix shapes:

- Destination allowlist by scheme/host/port for integration fetchers;
  denylist-only fixes are incomplete and retest should probe parser
  and redirect families again.
- Resolve-then-validate-then-connect to the validated address, with
  private/loopback/link-local ranges denied at connect time, redirects
  re-validated per hop, DNS rebinding window closed.
- Egress isolation: fetcher runs in a network segment with no route to
  internal services or metadata; metadata service hardened (token-
  required, hop limit) as defence in depth.
- Response handling: no raw internal body reflection, size/time limits,
  content-type restrictions for preview/import features.
- Header/method allowlisting on server-issued requests.

Retest: baseline canary still fetches if feature is intended; denial
control shape for each internal class previously reachable; redirect
and parser families that previously worked; stored URLs planted before
the fix no longer fetch internally. Verify legitimate integrations
(allowlisted hosts, webhook delivery to your listener) still function.
Record which reach classes were retested vs assumed fixed.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: fetcher feature × destination class (external, loopback,
private, metadata, forbidden scheme/port) × control type (direct,
redirect, parser variant, DNS). Entry points sharing one fetcher are
listed, not double-counted as coverage.

States:

- `confirmed`: proof packet complete for that reach class.
- `fetch-only`: attacker URL fetched, no policy violation shown.
- `negative`: baseline fetch works, internal classes denied with
  control-shaped responses, redirect hop re-validated. Missing baseline
  means the fetcher may simply be broken — not negative.
- `oracle-unreliable`: blind results inconclusive after calibration
  attempts; name what would resolve it.
- `parked-policy`: metadata/rebinding/scheme probes excluded by
  program rules; cite rule.
- `parked-async`: stored fetch not yet observed within window; needs
  longer watch, not a negative.
- `untested`: fetcher inventoried, workflow not run.
- `out-of-scope`: feature excluded; cite rule.

Coverage summary: counts per state and the list of fetchers never
baselined. "SSRF covered" requires every inventoried fetcher baselined
and each internal class resolved or explicitly parked; a single
webhook test does not cover the import pipeline.
