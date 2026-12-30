---
name: pack-cors
description: Decision layer for CORS — credentialed-read proof, origin-validation taxonomy, browser-realistic PoC discipline and severity calibration.
---

# PACK: CORS (DECISION LAYER)

This pack decides *whether a hostile origin can actually read an
authenticated response in a browser*. `hunt-cors` holds detection
shapes and validation patterns; this pack is the adjudication layer
between "Origin reflected" and a finding. CORS headers are not the
vulnerability. A credentialed cross-origin read of data the attacker
could not otherwise obtain is the vulnerability. Everything below
exists to prove or refute that sentence.

## 1. Scope & safety gate

- Proof uses your own account, your own data, and a PoC page on an
  origin you control. The PoC reads your fixture data and displays
  it to you; it is never sent to, or hosted for, real users.
- Test origins are yours or clearly synthetic (`https://canary-
  example.invalid` shapes for header probing; a real controlled
  origin for the browser PoC). Do not register lookalike domains
  of the target to test suffix validation — synthetic Origin
  header values answer the same question.
- State-changing cross-origin probes: only against your own
  fixture objects, reversible actions, minimum effect. Reading
  proof usually suffices; write proof needs program allowance.
- Null-origin and sandboxed-iframe PoCs run in your browser
  against your session only.
- If the API is documented as public/cross-origin by design,
  establish that from docs before probing; intended openness is
  not a finding (§7).
- Gate record: API surface, account, PoC origin, data class the
  endpoint returns, program stance on CORS reports.

## 2. Threat model & invariant

The invariant: **only origins the application intends may read
responses in a browser, and credentialed reads are limited to
first-party (or explicitly trusted) origins.**

The exploitability conjunction — all must hold for a read finding:

| Condition | Test |
|---|---|
| ACAO permits attacker origin | Reflected origin, or `*` where credentials not needed |
| Credentials allowed when needed | `Access-Control-Allow-Credentials: true` for cookie auth |
| Browser will send credentials | Cookie SameSite/partitioning permits cross-site send |
| Response contains data worth reading | Authenticated, non-public, attacker-valuable |
| Attacker can get a victim browser to run the PoC | Any website visit; no victim action beyond browsing |

Missing any condition collapses the claim to hardening or nothing.
Most CORS false positives are one-condition reports.

Auth-mechanism distinction that decides half of all reports:

- **Cookie/session auth:** ambient credentials; CORS misconfiguration
  is directly exploitable if the conjunction holds. SameSite=Lax/
  Strict cookies may not ride cross-site fetch — check the actual
  cookie attributes; `SameSite=None; Secure` is the exposed shape.
- **Bearer-token auth:** the token is not ambient; a hostile origin
  does not possess it, so reflected ACAO alone reads nothing.
  Finding needs a token-leak link or token-in-cookie reality —
  check where the token actually lives before claiming.
- **Unauthenticated API:** wildcard CORS on public data is design.
  Severity appears only if responses contain non-public data or
  state changes are possible cross-origin.

Origin-validation taxonomy — classify before severity:

- **Reflect-any:** every Origin echoed with credentials. Worst.
- **Null allowed:** `Origin: null` reflected with credentials;
  sandboxed iframes and some redirect/file contexts send null.
- **Regex flaws:** suffix/prefix/substring matching
  (`evil-target.com`, `target.com.evil.com`, `targetXcom` shapes
  as synthetic header values).
- **Subdomain trust:** any `*.target.com` allowed with credentials;
  impact depends on subdomain takeover/XSS surface — a chain
  judgement, not automatic severity.
- **Scheme downgrade:** `http://` origins trusted for an `https`
  API; network attacker relevance.
- **Allowlist correct, Vary missing:** cacheable CORS responses
  serving one origin's ACAO to another — cache pack territory.

Threat model: victim logged into the target visits an attacker
page; script there reads authenticated API responses cross-origin
and exfiltrates them, or performs state changes with the victim's
ambient credentials.

## 3. Surface inventory (where it hides, signals)

For each API surface record: auth mechanism, cookie attributes,
data sensitivity, CORS behaviour per origin class.

- **Main web API:** the endpoints the SPA calls; cookie auth and
  rich personal data make this the primary surface.
- **Mobile/partner APIs:** often wildcard or reflect-any for
  developer convenience, sometimes with the same session cookies.
- **GraphQL endpoints:** single URL, everything readable if CORS
  and credentials align; introspection vs data queries judged
  separately.
- **Auth endpoints:** login, token refresh, account recovery —
  credentialed reads here can bootstrap worse chains.
- **Admin/internal APIs** reachable from the internet: origin
  trust plus privileged data is the severe combination.
- **WebSocket handshakes:** CORS does not apply; origin checking
  is the application's job — a missing check is CSWSH, judged
  as its own class, not relabelled CORS.
- **Static/file downloads:** signed-URL and export endpoints
  whose responses carry documents or keys.
- **Third-party-hosted API domains** (`api.`, `*.cloud` shapes):
  confirm in-scope status before probing.

Signals: ACAO reflecting synthetic origins, ACAC true, `Vary:
Origin` absent on reflected responses, preflight allowing broad
methods/headers, CORS middleware configured at framework level
(one fix, many endpoints), and differing behaviour between API
versions or between web and mobile hosts.

Prioritise credentialed data endpoints; deprioritise public
content APIs and bearer-only APIs without ambient credentials.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline request.** Authenticated request to the endpoint
   with no Origin, then with a first-party Origin. Record ACAO/
   ACAC/Vary and the data returned. This is the intended shape.
2. **Synthetic-origin probe.** Same request, `Origin` set to a
   clearly foreign synthetic value. ACAO echo + ACAC true =
   candidate; anything less, classify and move on.
3. **Validation-taxonomy probes.** Null origin, suffix/prefix/
   substring shapes, subdomain shape, http-scheme shape — as
   header values only. Map exactly which origins are trusted.
4. **Preflight check.** `OPTIONS` with the foreign origin and
   requested method/headers the real attack needs. Browsers
   enforce preflight for non-simple requests; a permissive
   actual-response with a strict preflight may still block the
   read — test the path the browser takes.
5. **Cookie-send reality check.** Inspect session cookie
   SameSite/Secure/partitioning attributes. Determine whether
   a cross-site fetch from your PoC origin will carry them.
   Header permissiveness without cookie delivery is not a read.
6. **Browser PoC (decisive).** Host the PoC on your controlled
   origin, logged in as your fixture in the same browser,
   fetch the endpoint with credentials, display a canary field
   from your own data. Success here is the finding; failure
   here overrides header-based optimism.
7. **Negative controls.** PoC against an endpoint known strict,
   and PoC while logged out: both must fail to return private
   data. Controls prove the PoC reads via credentials, not via
   public access.
8. **Data-sensitivity confirmation.** Name the fields readable:
   profile, messages, keys, billing, admin data. Severity is
   priced from this list, not from the header shape.
9. **Write-path check (only if permitted).** Simple-request
   state change against your own fixture, reversible, to
   establish whether writes also cross origins.

Decision points: reflected ACAO without ACAC on cookie auth —
browser blocks credentialed read; informational. ACAC true but
SameSite blocks cookie send — test whether any auth cookie
lacks SameSite or a same-site subdomain PoC position exists;
otherwise downgrade honestly. Preflight strict but simple
requests readable — GET-based data endpoints remain exposed.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are Origin values and a self-hosted PoC; no victim traffic.

- **Foreign-origin reflection probes:** synthetic unrelated
  origin header values.
- **Null-origin probes:** `Origin: null` header, then sandboxed-
  iframe PoC if reflected with credentials.
- **Validation-shape probes:** suffix, prefix, substring,
  unescaped-dot, and subdomain shapes as synthetic header values.
- **Scheme probes:** http variant of a trusted https origin.
- **Preflight probes:** OPTIONS with foreign origin, methods,
  and headers mirroring the intended read/write.
- **Browser read PoC:** credentialed fetch from your origin
  displaying your own canary field.
- **Simple-request write canary:** form-shaped POST to your own
  fixture endpoint, reversible effect, where permitted.
- **Cache-variance probes:** same URL, two origins in sequence,
  checking whether the first ACAO is served to the second
  (hand storage proof to `pack-cache`).

Excluded: PoCs hosted for real users, lookalike domain
registration, reading any account but your fixture, and
exfiltration endpoints beyond your own display page.

## 6. Proof packet (exact artifacts required to claim)

- Endpoint record: URL, method, auth mechanism, cookie
  attributes, data fields returned.
- Header evidence: request Origin values and ACAO/ACAC/Vary
  responses for foreign, null, and shape probes — the taxonomy
  classification.
- Preflight request/response for the method/headers used.
- Browser PoC: code, hosting origin, screenshot or log showing
  your canary data read cross-origin while authenticated.
- Negative controls: logged-out PoC and strict-endpoint PoC
  results.
- Cookie-send analysis: SameSite attributes and observed
  behaviour in the PoC.
- Impact line: data classes readable (or write demonstrated),
  victim prerequisite (visit attacker page while logged in),
  and any chain dependency (subdomain trust needs a subdomain
  flaw — state it as dependency, not fact).
- Cleanup: PoC page removed or access-restricted after reporting
  if it contains target-specific code.

Header captures without the browser PoC are a candidate.
The PoC reading your own private data is the finding.

## 7. False-positive guards

- **Reflected ACAO, no ACAC, cookie auth:** browser refuses
  credentialed read. Informational; do not file as data theft.
- **Wildcard `*` with credentials:** browsers reject the
  combination for credentialed reads; `*` alone on public data
  is design.
- **Bearer-token APIs:** no ambient credential, no read. Check
  for tokens in cookies before conceding either way.
- **SameSite-blocked cookies:** permissive headers, cookies
  never sent cross-site — exploitability fails unless a
  same-site attacker position is proven.
- **Public data endpoints:** cross-origin readability of public
  content is the web working as intended.
- **Subdomain trust alone:** trusting `*.target.com` is a risk
  posture; severity needs a takeover/XSS link or a user-content
  subdomain. Report the dependency honestly.
- **Preflight-only permissiveness:** generous OPTIONS with
  strict actual responses does not yield reads.
- **Non-browser clients:** curl/Postman success proves nothing
  about browser enforcement; only the PoC decides.
- **Intended partner origins:** documented third-party
  integrations on an allowlist are design; the flaw is
  over-broad matching, not the allowlist's existence.

## 8. Severity & impact calibration

Severity = data sensitivity × credential reality × origin scope:

- **Reflect-any/null + ACAC + private data readable in PoC:**
  high; account data, messages, keys, or admin data push
  toward critical only with demonstrated breadth.
- **Regex-flaw origin trust:** high where the flawed shape is
  registrable/attainable in principle — argued from the pattern,
  without registering anything.
- **Subdomain trust:** medium as posture; high only with a
  proven subdomain link in the chain.
- **Scheme-downgrade trust:** low-medium; network position
  prerequisite discounts.
- **Write-capable cross-origin (simple requests):** priced by
  the state change; CSRF-equivalent impact, higher where
  responses are also readable (full API control shape).
- **Header-only candidates failing the conjunction:** informa-
  tional; file only if the program rewards hardening.

Discounts: SameSite mitigations partially holding, narrow data,
authentication with short sessions, PoC requiring unusual
browser conditions. Never price account takeover from profile-
field readability; name the data, price the data.

## 9. Chaining

- CORS + subdomain takeover/XSS: trusted-subdomain position
  becomes credentialed read; `pack-subdomain-takeover` proves
  the position, this pack proves the read.
- CORS + token-in-cookie: bearer design defeated by storage
  choice; the storage fact is the link to evidence.
- CORS read + sensitive endpoint (API keys, export): key
  material readable cross-origin escalates to API compromise;
  keys are your fixture's, shown redacted.
- CORS write + CSRF-token absence: cross-origin state change
  with readable response is stronger than blind CSRF; prove
  both halves on your fixture.
- Cacheable CORS + cache poisoning: one origin's ACAO stored
  for others; storage proof belongs to `pack-cache`.
- Chain rule: the browser PoC is the root link; downstream
  impact caps at demonstrated data/write scope.

## 10. Remediation & retest verification

Fixes that close CORS flaws:

1. Exact-match origin allowlist (scheme + host + port) for
   credentialed endpoints; reflect only allowlisted origins.
2. Never reflect null or arbitrary origins with credentials;
   drop ACAC where cross-origin credentialed reads are not a
   product requirement.
3. `Vary: Origin` on all CORS responses so caches key correctly.
4. Cookie hardening as defence-in-depth: SameSite=Lax/Strict
   where product flows allow, Secure, HttpOnly.
5. Subdomain trust narrowed to named subdomains; user-content
   subdomains excluded from credentialed trust.
6. Preflight and actual-response policy generated from the same
   allowlist configuration — one source of truth.

Non-fixes: regex allowlists with unescaped dots, checking
Origin contains the domain, wildcard with credentials,
fixing the web API while the mobile host reflects everything.

Retest: rerun taxonomy probes, preflight, and the browser PoC
from your origin. Pass = foreign/null/shape origins not
reflected with credentials, PoC blocked, first-party app still
functions. Check sibling hosts/versions for the same middleware.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Endpoint + auth + data class recorded | Origin probes run |
| `strict` | Foreign origins not trusted | Closed |
| `candidate` | ACAO/ACAC permissive, conjunction incomplete | Cookie/PoC checks run |
| `poc-blocked` | Headers permissive, browser read fails | Reason recorded, closed/downgraded |
| `confirmed` | Browser PoC reads own private data | Report filed |
| `intended-open` | Public/documented cross-origin design | Data sensitivity verified |
| `blocked-scope` | Host/API excluded by program | Scope changes |
| `blocked-fixture` | No account/PoC origin available | Fixture obtained |
| `not-applicable` | No browser-consumed API surface | — |

Rules: one row per API host/version, not per endpoint, unless
policy differs; `candidate` without a PoC attempt is unfinished
work, not a finding; `poc-blocked` rows record which conjunction
condition failed so re-tests target the right change.
