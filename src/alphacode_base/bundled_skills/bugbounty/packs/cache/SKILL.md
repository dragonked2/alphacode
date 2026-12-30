---
name: pack-cache
description: Decision layer for web cache poisoning and deception — cache-key inference, buster-isolated canaries, audience proof and TTL-aware severity.
---

# PACK: WEB CACHE POISONING & DECEPTION (DECISION LAYER)

This pack decides *whether a cache actually serves your canary to a
victim-shaped request, and what that is worth*. `hunt-cache-poisoning`
holds the unkeyed-input catalogue and chains; this pack is the
adjudication layer between "header reflected" and a finding. A cache
bug is a claim about other people's responses. Prove it with a clean
request that never sent the poison — and never poison a URL real
users will actually request.

Two sibling flaws, judged separately: **poisoning** (attacker content
stored and served to others) and **deception** (victim's private
response stored and served to the attacker). Different invariants,
different proof, different severity. Name which one you are testing.

## 1. Scope & safety gate

- Cache-buster isolation is mandatory: every poisoning probe carries
  a unique buster (query value or path segment) so the poisoned
  entry lives at a URL only you will request. Poisoning a live
  homepage, login page, or shared asset URL is harming real users,
  whatever the program's bounty table says.
- Confirm the program permits cache testing; some programs exclude
  it precisely because of shared-cache blast radius. The buster
  discipline is how you comply in spirit even where permitted.
- Deception probes use your own authenticated session and your own
  private page; the "attacker" fetch is your second, unauthenticated
  client. Never induce caching of another user's response.
- Canary content only: unique marker strings in reflected positions.
  No script payloads in poisoned entries, even buster-isolated —
  marker reflection in a clean response proves the mechanism.
- Mind TTL and purge: record how long your entry may live, prefer
  short-lived surfaces, and note expiry in the report so the
  program knows when the canary self-cleans.
- Volume discipline: cache probing is a handful of requests per
  hypothesis. Flooding to force eviction or fill is out of bounds.
- Gate record: program stance, buster scheme, canary marker,
  surfaces, expected TTL, cleanup/expiry note.

## 2. Threat model & invariant

Poisoning invariant: **the cache key must capture every input that
influences the response.** If an unkeyed input (header, cookie,
query parameter, body field) changes the response body, headers,
or status, one user's input can be served to everyone who shares
the key.

Deception invariant: **private responses must never enter a shared
cache.** If path/extension confusion makes the cache store an
authenticated page as if it were a static asset, the next requester
receives the victim's content.

Claim ladder for poisoning:

| Rung | Claim | Evidence |
|---|---|---|
| P1 | Input reflected in response | Marker in your own response |
| P2 | Response is cacheable | Cache headers/Age/HIT behaviour observed |
| P3 | Input is unkeyed | Clean request (no input) returns marker |
| P4 | Victim-shaped impact | Marker in security-relevant context/audience |

P1+P2 without P3 is a reflection, not poisoning. P3 with a marker
in an inert position is a real but low finding. P4 — marker in a
script context, redirect target, password-reset link host, or
served to unauthenticated users at a trusted URL shape — carries
the severity. Reports claiming P4 from P1 evidence are the classic
cache false positive.

Key-inference model: the key is some function of method, host,
path, query (all/some/none), selected headers/cookies, and
normalisation rules. Your experiments (§4) exist to infer that
function, one variable at a time. Normalisation differentials —
trailing slash, case, encoding, duplicate parameters, parameter
ordering — are key-function questions, not payload tricks.

Threat model: an unauthenticated or low-privilege attacker sends
one crafted request; the shared cache then serves the result to
victims who request the same key, or stores a victim's private
response for the attacker to collect.

## 3. Surface inventory (where it hides, signals)

For each candidate record: cache layer (CDN, reverse proxy, app),
cacheability signals, key inputs suspected, audience, TTL.

- **CDN-fronted pages:** marketing, docs, help centre, status
  pages — long TTLs, broad audience, often header-reflecting
  localisation/geo features.
- **Localisation/geo/device variants:** language, currency,
  country, user-agent-based content — variant inputs are key
  suspects by design.
- **Redirectors:** host/path-based redirects, `X-Forwarded-Host`
  trust, scheme/host reflection in `Location` and canonical URLs.
- **Password-reset and email-link generation:** host header flows
  into links; poisoning or direct reflection here is account-
  takeover-shaped — prove with your own reset email only.
- **Static-asset confusion:** dynamic pages reachable with static
  extensions or path suffixes (`/account/profile.css` shapes),
  the deception surface.
- **API responses behind CDN:** JSON with reflected parameters,
  error responses cached with attacker content, `Vary` absent.
- **Fat-GET / body-carrying requests:** parameters in body that
  the cache ignores but the origin honours.
- **Error and 404 pages:** frequently cached, frequently
  reflecting, frequently forgotten in key design.

Signals: `Age`, `X-Cache: HIT`, `CF-Cache-Status`, `Cache-Control:
public` on dynamic pages, `Vary` missing where variants exist,
`Set-Cookie` on cached responses (a red flag for deception),
response time collapse on second request, and identical `ETag`
across variant inputs.

Prioritise: unauthenticated cacheable pages with reflected input,
host-trust in link generation, and authenticated pages reachable
under static-looking paths. Deprioritise per-user private caches
(`Cache-Control: private` honoured) and no-store surfaces.

## 4. Detection workflow (ordered experiments, controls)

All steps under a unique cache buster per hypothesis.

1. **Cacheability baseline.** Request the buster URL twice,
   identical. Record cache headers, Age progression, HIT/MISS
   behaviour, TTL hints. Not cacheable = poisoning closed for
   this surface; deception may still apply elsewhere.
2. **Reflection check (P1).** Add the canary via the suspected
   unkeyed input (header/cookie/parameter). Marker in response =
   input reaches output. Note the context: body text, attribute,
   script, header, redirect.
3. **Key test (P3).** Immediately request the same buster URL
   *without* the input, from a clean client profile. Marker
   present = unkeyed and stored. Marker absent = keyed, not
   stored, or already expired — distinguish via cache headers
   and a repeat of step 2.
4. **Control buster.** Repeat steps 2–3 on a second buster with
   a different marker. Independent replication kills coincidence
   and cross-contamination explanations.
5. **Key-function mapping.** Vary one candidate key input at a
   time (query parameter, cookie, language header, host variant)
   and observe whether the stored marker follows. The map of
   what is keyed vs unkeyed is the technical core of the report.
6. **Audience test.** Fetch the poisoned buster URL as
   unauthenticated and as account B. Who receives the marker
   defines blast radius; authenticated-only poisoning of your
   own session is a much smaller claim.
7. **Deception test (separate track).** Authenticated as you,
   request your private page under a static-looking path variant
   with a buster. Then fetch the same URL unauthenticated.
   Your private marker in the unauthenticated response = stored
   private content. Purge/expire note is critical here.
8. **Expiry observation.** Re-fetch after intervals to bound TTL;
   record when the marker disappears. Severity and cleanup both
   need the number.
9. **Negative controls.** A buster URL never poisoned must serve
   clean content; a keyed input variation must not leak the
   marker across keys. Failed controls invalidate the run.

Decision points: reflection but no storage — check status-code
cacheability (errors cached differently), `Set-Cookie` suppression,
and whether only specific methods/paths store. Storage but marker
only for your session — suspect per-user cache partitioning;
audience test decides. Intermittent HITs — multiple edge nodes;
repeat until node behaviour is characterised, and say so.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are marker placements under buster isolation; the unkeyed-
input catalogue lives in `hunt-cache-poisoning`.

- **Header-reflection canaries:** unique marker via forwarded-host,
  forwarded-proto, language, geo, and custom-header shapes the
  surface plausibly consumes.
- **Cookie canaries:** marker in preference/session-adjacent
  cookies that influence rendering.
- **Query-parameter canaries:** marker in parameters the page
  reflects but the key may ignore; duplicate-parameter shapes
  where origin and cache read different occurrences.
- **Path-normalisation canaries:** trailing-slash, case, encoding,
  and suffix variants of the same buster URL, testing whether
  key and origin normalise identically.
- **Fat-GET canaries:** marker in a request body on a GET, where
  the origin honours it and the cache keys only the URL.
- **Redirect canaries:** marker host/path values observing
  `Location` and canonical-link generation, stored or reflected.
- **Deception path canaries:** static-extension and delimiter
  suffixes on your own private page URL, buster-isolated.
- **Error-page canaries:** marker reflected in 404/500 bodies,
  tested for storage like any other response.

Excluded: script-bearing poison, poisoning non-buster URLs,
cache-fill/eviction flooding, and deception probes against any
account but your own.

## 6. Proof packet (exact artifacts required to claim)

- Surface record: URL shape, cache layer evidence, audience,
  program permission for cache testing.
- Buster scheme stated explicitly, with assurance no live URL
  was poisoned.
- Baseline cacheability evidence: headers, Age/HIT sequence.
- Poisoning request (marker input) and clean request (no input)
  pair, full headers, marker visible in the clean response —
  the P3 proof.
- Control buster replication and negative-control results.
- Key-function map: which inputs are keyed, which are not,
  from the mapping experiments.
- Audience results: unauthenticated / account B fetches.
- Context statement: where the marker lands (inert text, script
  context, redirect, link host) — P4 reasoning, inference
  labelled.
- TTL/expiry observation and cleanup status of canary entries.
- For deception: authenticated store request, unauthenticated
  collect response containing your private marker, path variant
  used, and expiry/purge status.

Reflection screenshots without the clean-request pair are P1.
The pair, replicated, is the finding.

## 7. False-positive guards

- **Reflection ≠ poisoning.** Without the clean-request marker,
  there is no cache claim, whatever reflected.
- **Private/browser cache.** Marker served from your own browser
  cache mimics shared poisoning. Clean client profile, cache
  headers, and account-B fetch separate them.
- **Per-user partitioning.** Some CDNs key on session cookie;
  marker following only your session is correct isolation.
- **Keyed input, wrong guess.** Marker absent on clean request
  may mean the input *is* keyed — a control working. Record the
  negative; do not escalate exoticness indefinitely.
- **Set-Cookie / no-store suppression.** Responses the cache
  refuses to store cannot be poisoned at that layer; another
  layer might store — prove per layer or close.
- **Edge-node inconsistency.** One node poisoned, others clean:
  real but partial; report node behaviour honestly instead of
  claiming global poisoning.
- **Deception lookalikes.** Static suffix returning a login page
  or generic shell is not stored private content; the private
  marker must be in the collected response.
- **Host reflection without storage.** Direct host-header
  reflection in your own reset email is a host-trust bug; it
  becomes cache poisoning only with P3 storage proof. Label
  the mechanism you proved.

## 8. Severity & impact calibration

Severity = rung × context × audience × TTL × URL trust:

- **P3, inert marker context, authenticated audience:** low.
- **P3, marker in script/attribute context on a trusted page
  shape:** medium-high — stored-XSS-shaped, priced by audience
  and whether script execution is contextually plausible
  (argued, not demonstrated with live script).
- **P3, redirect/link-host control:** medium-high; password-
  reset link poisoning is high where the reset flow is proven
  to use the poisoned host, with your own account's email.
- **Deception, private page stored and collectable:** medium-
  high by data sensitivity; session/account pages at the top.
- **TTL multiplier:** minutes vs days changes victim count by
  orders of magnitude; state the observed TTL beside severity.
- **Unauthenticated poisoning of unauthenticated audience** is
  the broadest blast radius; authenticated-only, self-session
  effects are the narrowest.

Discounts: buster-only reachability in practice (real URL not
poisonable because key includes the varying part — then say so),
short TTL, narrow audience, inert context, WAF stripping the
input for real users. Never price mass victimisation from a
buster-isolated proof without the key-function argument for
why the live URL shares the flaw.

## 9. Chaining

- Cache + stored XSS context: this pack proves storage/audience;
  script-context execution judged under XSS rules, marker-only.
- Cache + host-trust + password reset: poisoned host in reset
  links, proven end-to-end with your own reset email.
- Deception + session data: stored private page containing
  tokens/keys raises severity; contents are your own account's.
- Cache + CORS/headers: poisoned response carrying attacker
  headers is a header-injection link; prove header storage in
  the clean response.
- Cache as amplifier: a low reflection becomes stored, broad-
  audience impact; severity belongs to the chain, root fix is
  the key function.
- Chain rule: storage proof (P3) is the root link; downstream
  impact claims cap at their own demonstrated rung.

## 10. Remediation & retest verification

Fixes that close cache flaws:

1. Key on every input that influences the response, or stop
   letting unkeyed inputs influence cacheable responses
   (ignore forwarded-host/language variants at origin, or
   `Vary` on them correctly).
2. `Cache-Control: private, no-store` on authenticated/private
   responses; never store `Set-Cookie` responses in shared cache.
3. Normalise path/query identically at cache and origin;
   reject static-extension suffixes on dynamic routes.
4. Host allowlisting for link generation and redirects,
   independent of request headers.
5. Purge poisoned entries on deploy/fix and monitor for marker-
   shaped anomalies in cached objects.

Non-fixes: shortening TTL alone, blocklisting one header at the
WAF, `Vary: *` misunderstood as a fix (it disables caching —
acceptable only if intended), fixing one CDN rule while the
origin still reflects into other cache layers.

Retest: rerun baseline, poison/clean pair on fresh busters,
control buster, audience fetches, and the deception track.
Pass = clean response marker-free, private variants not stored,
legitimate caching still HITs for static content. Wait out or
purge old canary entries before declaring pass, and say which.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Surface + cache layer recorded | Cacheability baseline |
| `not-cacheable` | No storage observed at any layer | Closed (deception checked) |
| `reflection-only` | P1 proven, P3 negative | Key map completed or closed |
| `signal` | P3 seen once, unreplicated | Control buster run |
| `confirmed` | Full proof packet (§6) at stated rung | Report filed |
| `deception-confirmed` | Private marker collected unauthenticated | Report filed, expiry noted |
| `blocked-scope` | Cache testing excluded by program | Scope changes |
| `blocked-fixture` | No account/private page for deception | Fixture obtained |
| `not-applicable` | No shared cache in path | — |

Rules: one row per surface per flaw (poisoning/deception);
`reflection-only` rows record the key map so the surface is not
re-probed blindly; every confirmed row carries buster scheme,
TTL, and cleanup status.
