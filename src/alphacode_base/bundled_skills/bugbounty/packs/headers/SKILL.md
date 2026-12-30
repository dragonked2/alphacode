---
name: pack-headers
description: Headers decision pack — prove Host/forwarded-header trust, response-splitting, and security-header gaps by effect, or close them with decision-point controls.
---

# Pack: Headers (decision layer)

Companion to `hunt-headers`, which catalogs header attacks and
scanner-noise distinctions. This pack decides whether any component
makes a security, routing, or caching decision from a header it did
not set — and separates that from missing-header checklists, which
are hardening notes until tied to an exploitable decision. Every
probe carries a canary value and is judged by effect read-back, not
by reflection alone.

## 1. Scope & safety gate

- Authorized scope, your own accounts/inboxes/domains. Host-header
  probes that generate links (password reset, invites) are delivered
  only to your inbox; cache-related probes use canary URLs/values
  that cannot poison content for other users.
- No cache poisoning of shared, real URLs: if a response is cacheable
  by shared caches, probe with a unique canary path/query so any
  stored response is yours alone, and verify purge/expiry behavior
  for your canary only.
- Response-splitting probes use inert canary header values; never
  inject Set-Cookie or Location values that could affect another
  user's response, and never store split responses in shared caches.
- Forwarded-header trust probes (IP allowlists, geo/rate-limit
  identity) run against your own account's limits and access, not to
  reach admin surfaces belonging to others; reaching your own
  tenant's gated page via spoofed headers is the proof shape.
- Stop conditions: canary content served to a second account/browser
  that should not see it via a shared cache (record, request purge,
  disclose), or reset/invite mail generated to addresses not yours.

## 2. Threat model & invariant

Headers are attacker-controlled input unless a trusted proxy sets or
strips them. Failures occur where applications, caches, or routing
layers trust them for decisions.

Invariant to test, per decision point:

> No security, routing, identity, or cache-key decision depends on a
> client-supplied header value unless a trusted edge overwrites it
> and the application can distinguish edge-set from client-set.

Decision points and failure shapes:

| Decision | Trusted header | Failure |
|---|---|---|
| Absolute URL generation | Host, X-Forwarded-Host | Reset/invite links point to attacker domain |
| Routing / tenant selection | Host, X-Forwarded-Host | Wrong tenant/vhost served, internal vhost reached |
| Access control / allowlist | X-Forwarded-For, X-Real-IP | IP restrictions spoofed |
| Rate-limit / abuse identity | X-Forwarded-For | Limits evaded or victim framed |
| Cache keying | Host, forwarded proto/host, varied headers | Poisoned response served to others |
| Scheme/redirect logic | X-Forwarded-Proto | Downgrade, redirect loops, cookie Secure decisions |
| Path routing / ACL | X-Original-URL, X-Rewrite-URL | Front-door ACL bypassed to backend routes |
| Response construction | Any reflected value with CRLF | Response splitting, injected headers/cookies |
| Browser security policy | Response headers (CSP, framing, sniffing, HSTS) | Missing/weak policy enabling other classes |

The last row is policy, not trust: missing security headers rate by
what they enable on that surface, never as standalone criticals.

## 3. Surface inventory

Inventory decision points, not just endpoints:

- Link-generating flows: password reset, invites, email verification,
  share links, export download URLs, sitemap/canonical generation.
- Multi-tenant/vhost routing: how tenant is selected, default vhost
  behavior, internal/admin hostnames if documented or discoverable
  in scope.
- IP-based controls: admin allowlists, geo restrictions, rate limits,
  abuse counters — and whether a CDN/proxy in front sets forwarded
  headers (edge behavior determines exploitability).
- Cache behavior: which responses are shared-cacheable, Vary headers,
  cache keys as evidenced by hit/miss headers on your canary URLs.
- Rewrite/override handling: X-Original-URL-style headers honored by
  frameworks/proxies in the stack.
- Reflection points: header values reflected in responses, logs,
  admin dashboards (stored-XSS-adjacent), error pages.
- Security-header posture per surface class: authenticated app,
  login, API, user-content hosting — policy needs differ per class.

Rig: your account/inbox, canary domain you control, a second browser
profile for cache-effect read-back, and baseline captures of link
generation and cache behavior on canary URLs.

## 4. Detection workflow (ordered experiments, controls)

The plain host-header attempt is mandatory before exotic variants:
inject, then read the effect where the decision lands (inbox, cache,
routing). Status codes alone decide nothing.

1. **Baseline (control).** Normal request; capture generated links,
   routing, cache headers on a canary URL.
2. **Host injection → link read-back.** Request a reset/invite for
   your account with Host set to your canary domain; inspect the
   email in your inbox. Also X-Forwarded-Host variant. Poisoned link
   delivered to you is complete proof.
3. **Host injection → routing.** Host values naming your second
   tenant/vhost and a nonexistent host; observe which application/
   tenant answers. Default-vhost fallthrough serving the app under
   any Host is the precondition for several chains.
4. **Forwarded-for trust.** Against your own IP-gated/rate-limited
   surface: spoofed X-Forwarded-For values (single, chained,
   malformed). Effect on your access/limit decides; note whether the
   edge appends or overwrites.
5. **Forwarded-proto/host in URLs and redirects.** Scheme/host in
   generated absolute URLs and redirects under spoofed values,
   read back in response and inbox.
6. **Cache-key differential.** On your canary URL: request with
   canary header value, then clean request from second profile.
   Canary content in the clean response proves key exclusion plus
   storage — on your URL only. Check Vary and hit/miss evidence.
7. **Rewrite-header ACL check.** X-Original-URL/X-Rewrite-URL naming
   your own tenant's gated route while requesting a public route;
   effect read-back decides whether front-door ACLs are bypassable.
8. **CRLF / splitting probes.** Encoded CRLF in reflected header/
   parameter values with inert canary header name; inspect raw
   response for injected header lines. Judge by raw bytes, not
   parsed view.
9. **Security-header audit by surface.** CSP, framing protection,
   X-Content-Type-Options, HSTS, referrer policy on login/app/API/
   user-content surfaces; tie each gap to a concrete enabling story
   or file as hardening.
10. **Log/dashboard reflection.** Canary header values that would
    appear in admin/log views you legitimately access; encoding
    there decides stored-XSS adjacency. No access to such views =
    untested, not assumed.

Decision rule: confirmed requires effect at the decision point —
poisoned link in inbox, wrong tenant served, allowlist passed,
canary served from cache to clean profile, injected header in raw
response. Reflection without decision is a lead.

### Edge cases that change the verdict

- **Absolute-form request line:** proxies and origins may disagree
  on which host an absolute-form URI names; canary host in the
  request line vs Host header is a distinct differential.
- **Port in Host:** link generation preserving an attacker-supplied
  port can redirect tokens to a nonstandard port on a real host;
  judge by delivered link in your inbox.
- **Forwarded header chains:** multiple X-Forwarded-Host values —
  first vs last wins differs by framework; test both positions with
  canary values.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Values are canary domains/strings you control; families name the
header and decision tested.

- **Host = canary domain** on link-generating requests to your inbox.
- **X-Forwarded-Host = canary** where Host is validated but forwarded
  is trusted.
- **Duplicate/conflicting Host** and absolute-form request lines,
  where parser differentials are suspected.
- **X-Forwarded-For spoof set:** single, chained with your real IP
  appended/prepended, malformed — against your own gates.
- **X-Forwarded-Proto downgrade** value on URL/redirect generation.
- **Cache canary header:** unique value on unique URL, clean-profile
  read-back.
- **Rewrite-header route naming** your gated route.
- **Encoded CRLF + inert canary header** in reflected values.

Out of bounds: poisoning shared real URLs, reset mail to others,
splitting responses others will receive, and allowlist spoofing to
reach surfaces outside your tenant.

## 6. Proof packet

- Decision-point inventory entry: header, decision, edge/proxy
  context.
- Baseline captures (links, routing, cache behavior).
- Winning probe and effect read-back: email as received, tenant
  served, clean-profile cached canary, raw response bytes.
- Edge-attribution: evidence whether the trusted edge strips/sets
  the header or passes client values through — this determines
  real-world exploitability.
- Security-header table per surface with enabling story per gap.
- Cleanup: canary cache entries purged/expired, test mail deleted,
  no shared content affected statement.

## 7. False-positive guards

- **Reflection ≠ trust.** Host echoed in an error page is not link
  poisoning; the decision-point effect is required.
- **Edge strips it:** if the CDN/proxy overwrites forwarded headers,
  direct-origin trust may be unreachable in production; report with
  reachability evidence, not assumption either way.
- **Any-Host default vhost** serving a marketing site is common;
  severity needs a decision (links, tenant, cache) riding on it.
- **Missing security headers** without an enabling surface are
  hardening; scanner severity is not adopted.
- **Cache canary on your unique URL** proves keying/storage; impact
  on real URLs is argued from shared cache behavior, not by
  poisoning one.
- **CRLF rejected by framework** with 400 is a control; encoded
  variants that still fail close the family.
- **X-Forwarded-For used for logging only** is not access control;
  find the decision before claiming.

## 8. Severity & impact calibration

- **Critical:** reset/invite link poisoning to attacker domain
  (token capture argued from your inbox proof), allowlist spoofing
  reaching admin functions, cache poisoning of authenticated/shared
  content argued from canary proof.
- **High:** tenant routing confusion, rewrite-header ACL bypass to
  gated routes, response splitting with cookie/location injection
  potential on shared responses.
- **Medium:** rate-limit identity spoofing, proto downgrade affecting
  cookie/redirect security, framing/CSP gaps on sensitive surfaces
  with concrete clickjacking/XSS-enabling story.
- **Low/Informational:** missing headers on low-sensitivity
  surfaces, reflection without decision, any-Host marketing vhost.
- Calibrate on decision sensitivity and edge reachability; a
  critical-shaped trust failure behind an edge that strips the
  header is a defense-in-depth report, stated as such.

## 9. Chaining

- **Host trust → recovery token capture:** coordinate with
  `pack-account-recovery`; this pack proves link generation trust.
- **Cache poisoning → stored XSS/content:** canary proof plus
  content-type analysis; real-URL poisoning is argued, not executed.
- **Forwarded-for trust → rate-limit/allowlist bypass:** coordinate
  with `pack-mfa`/`pack-account-recovery` where guessing bounds
  depend on IP identity.
- **Rewrite-header → function authorization bypass:** coordinate
  with `pack-api`.
- **Header reflection → log/dashboard XSS:** encoding at the viewing
  surface decides; hand execution to the XSS surface.

## 10. Remediation & retest verification

Expected fixes: configured canonical host for link generation;
allowlisted Host values with default-vhost rejection; edge strips/
overwrites forwarded headers and app trusts only edge-set values;
cache keys including all varied decision headers with correct Vary;
rewrite headers disabled or ACLs applied post-rewrite; CRLF rejected
in reflected values; security headers set per surface class.

Retest protocol:

1. Baseline links/routing/cache behavior intact.
2. Host/forwarded probes produce configured-host links in your
   inbox and correct tenant routing.
3. Forwarded-for spoofs no longer move your gates/limits.
4. Cache canary not served to clean profile; Vary corrected.
5. Rewrite/CRLF families rejected; security-header table re-audited.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-link-poisoning` | Generated link host attacker-controlled | Email in your inbox |
| `confirmed-routing-trust` | Host/forwarded value selects tenant/vhost wrongly | Routing read-back |
| `confirmed-identity-trust` | Forwarded-for moves allowlist/limit | Gate effect on your account |
| `confirmed-cache-key-gap` | Canary served to clean profile | Two-profile cache proof |
| `confirmed-splitting` | Injected header in raw response | Raw bytes |
| `edge-mitigated` | App trusts header, edge strips it | Edge behavior evidence |
| `policy-gap` | Security-header gap with enabling story | Surface table |
| `decisions-hold` | All decision points reject spoofed values | Per-point negatives |
| `untested` | Decision point inventoried, no probes | — |

Close the class when every decision point has a state; a header
checklist scan alone is not coverage.
