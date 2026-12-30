---
name: pack-jwt
description: Decision pack for JWT — verification-invariant gates, claim/key confusion proof, revocation and severity calibration, ledger states above hunt-jwt.
---

# Pack: JSON Web Tokens (JWT)

This pack is the decision layer for token format and verification.
`hunt-jwt` owns attack technique and the completion ladder; `pack-auth`
owns session lifecycle around the token; `pack-oauth` owns issuance
bindings. This file owns when a tampered token becomes a finding:
which verification property failed, and what privilege the forged or
altered token actually obtained on fixtures.

Decision summary:

| Question | Answer rule |
|---|---|
| Token decodes to interesting claims? | Normal. JWTs are signed, not encrypted. |
| `alg:none` accepted anywhere? | Finding at the privilege that endpoint grants. |
| Claim edited, signature invalid, still works? | Verification failure; prove privilege gain. |
| Weak secret suspected? | Crack only your own token, offline, bounded wordlist. |
| Long expiry alone? | Policy note unless revocation also fails. |

## 1. Scope & safety gate

- Tamper only with tokens issued to your fixture accounts. Never
  replay, alter, or brute-force a token belonging to another user;
  if one surfaces in logs/URLs, do not use it — report exposure
  through the program channel.
- Secret cracking: offline, against your own token, with a bounded
  dictionary appropriate to proving weak-secret class. Finding the
  secret is proof; using it to forge tokens for real users is harm.
  Forge only fixture identities, including a fixture admin if you can
  provision one; otherwise argue privilege from claim semantics.
- Key-confusion and header-injection probes (`jku`/`x5u`/`kid`) point
  only at infrastructure you control; never make the target fetch
  attacker URLs beyond your listener, and check program SSRF rules —
  the fetch leg follows `pack-ssrf` restraint.
- Do not enumerate `kid` values against production key stores beyond
  the small set needed to characterize lookup behaviour on your
  tokens.
- Tokens in evidence: redact signatures and full token strings;
  show header/claims and short hashes for identity across steps.
- Respect program rules on auth-token testing and test-account
  provisioning; enterprise IdP-issued tokens may be out of scope for
  format attacks even when RP validation is in scope.

Gate output: fixture tokens and issuers, permitted probe families,
listener for key-fetch probes, cracking bound, redaction rule.

## 2. Threat model & invariant

Invariant: a token is accepted only if its signature verifies under a
key the issuer chose, for the algorithm the issuer intended, with
claims (issuer, audience, expiry, subject, tenant, scope) valid for
this service and this moment — regardless of what the token header
asks for. The header is attacker input, never instructions.

Verification properties, named separately in every claim:

- Signature required: unsigned/`none` tokens rejected everywhere,
  including legacy, mobile, websocket, and internal-verifier paths.
- Algorithm pinned: verifier accepts only issuer-intended algorithms;
  symmetric/asymmetric confusion (RS256→HS256 with public key as HMAC
  secret) impossible by construction.
- Key selection trusted: `kid`/`jku`/`x5u`/`jwk` cannot steer the
  verifier to attacker keys, files, or queries; key lookup is a
  server-side allowlist.
- Claim validation complete: `exp`/`nbf`/`iat` enforced with sane
  clock skew, `iss` and `aud` checked per service, `sub`/`tenant`/
  role claims not client-malleable, type confusion (string vs array
  vs number) rejected.
- Secret strength: HMAC secrets high-entropy, not dictionary words,
  app names, or defaults from frameworks/tutorials.
- Revocation/lifetime: logout, password change, grant removal, and
  key rotation actually end acceptance within a bounded window;
  refresh tokens rotate with reuse detection (lifecycle detail in
  `pack-auth`/`pack-oauth`).
- Storage/transport: tokens not in URLs, not in broadly-readable
  storage where XSS would harvest them, cookies flagged appropriately
  when cookie-carried.

Attacker model: holder of their own low-privilege token, or no token,
seeking another identity, higher role, other tenant, or longer
lifetime. If the attack needs a victim's token first, that theft is a
separate finding and the chain must say so.

## 3. Surface inventory (where it hides, signals)

Inventory verifiers, not tokens. Each service/endpoint that accepts a
JWT is a separate cell; shared libraries still get sibling checks.

Surfaces:

- API bearer tokens, session JWTs in cookies, websocket auth tokens.
- ID tokens at RP callback, access tokens at resource servers,
  refresh tokens at token endpoint.
- Password-reset, email-verify, invite, magic-link tokens in JWT form.
- Service-to-service tokens, webhook payloads signed as JWT,
  partner/embedded-app tokens, iframe/widget auth.
- Mobile app tokens, device tokens, CLI personal tokens in JWT form.
- Multiple issuers: first-party, social IdP, enterprise IdP, legacy
  auth service — each with its own keys and validation code path.
- JWKS endpoints, discovery documents, key rotation behaviour.
- GraphQL, gRPC, and realtime gateways verifying tokens independently
  of the REST layer.

Signals: `alg` variety across tokens from one issuer; `kid` values
that look like paths, URLs, or SQL fragments; claims carrying role/
tenant/plan that the UI also trusts; expiry measured in weeks;
tokens accepted after logout in your own test; different services
accepting each other's tokens; error messages distinguishing signature
vs expiry vs audience failures (oracle for probing, note it).

Prioritize: signature/algorithm failures > key-selection steering >
claim/audience confusion > weak secret > revocation/lifetime >
storage hygiene.

## 4. Detection workflow (ordered experiments, controls)

Fixtures: low-privilege account token T-low, second account token
T-peer (different tenant if applicable), expired token if you can
obtain one by waiting or short-lived issuance, fixture admin token
only if self-provisionable.

Ordered experiments:

1. Baseline decode: header, claims, issuer, audience, lifetime, key
   id; identify every verifier surface accepting T-low.
2. Integrity probes: flip a claim (role/tenant/subject to fixture
   values) without re-signing; truncate/corrupt signature; remove
   signature. Acceptance of any = verification failure, stop and
   characterize privilege.
3. Algorithm probes: `none` variants, algorithm downgrade, RS→HS
   confusion using the issuer's public key from JWKS where applicable.
4. Key-selection probes: `kid` traversal/injection shapes, `jku`/`x5u`
   to your listener JWKS, embedded `jwk` — each only as far as
   proving verifier steering on fixture identity.
5. Claim validation: expired token, future `nbf`, wrong `iss`/`aud`
   (token from sibling service/client), type-confused claims,
   missing required claims, tenant claim swapped to fixture peer.
6. Weak-secret check: bounded offline dictionary against T-low only,
   if HMAC; success proves class, forge fixture-admin claim only if
   a fixture admin identity exists to receive it, else stop.
7. Cross-verifier matrix: T-low and tampered variants against REST,
   GraphQL, websocket, mobile API, internal-facing endpoints in
   scope. One verifier's strictness says nothing about siblings.
8. Revocation/lifetime: logout, password change, grant removal, key
   rotation if observable; measure acceptance window for T-low and
   refresh token reuse.
9. Storage/transport audit: token in URL, logs you can see, browser
   storage, cookie flags; XSS-harvestability argued via `pack-xss`
   only if an XSS is independently proven.

Controls: untampered T-low works before and after each probe family;
tampered token differs in exactly one property; privilege proven by
authenticated action as the claimed fixture identity, not by a 200 on
a public endpoint.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by verification property; concrete construction in
`hunt-jwt`. All forged identities are your fixtures.

- Unsigned family: `none` algorithm, empty signature, missing
  signature segment, case/encoding variants of algorithm name.
- Confusion family: asymmetric-to-symmetric with public key material,
  algorithm substitution within symmetric family, key-length edges.
- Key-steering family: `kid` path/SQL/command shapes, `jku`/`x5u`
  listener URLs, embedded `jwk`, certificate header variants.
- Claim family: role/tenant/subject/scope edits to fixture values,
  `exp` extension, `aud`/`iss` substitution, type confusion,
  duplicate-claim JSON, null/empty claim handling.
- Parser family: duplicate header keys, base64url padding/whitespace,
  extra segments, nested JWT (JWE confusion where applicable),
  unicode in claim names.
- Secret family: bounded dictionary + framework-default candidates
  against your HMAC token, offline only.
- Replay family: expired token, revoked token, refresh reuse,
  token from sibling client/service, token after key rotation.
- Transport family: token via query string, alternate header names,
  cookie vs bearer precedence when both present with different
  fixture identities.

Forbidden in this pack: forging real-user or real-admin identities,
using a cracked secret beyond fixture proof, harvesting tokens from
logs/URLs belonging to others, key-store enumeration at scale.
Privilege beyond fixtures is argued from claim semantics, labelled
inference.

## 6. Proof packet (exact artifacts required to claim)

- Token anatomy: header and claims of baseline fixture token
  (redacted signature), issuer/audience/lifetime, verifier surface.
- Tamper description: exactly one property changed, construction
  method, resulting header/claims.
- Acceptance evidence: request with tampered token, response proving
  authenticated action as claimed fixture identity or role.
- Rejection contrast: where available, a correctly rejected variant
  (e.g. wrong audience rejected, expired accepted) to bound the flaw.
- Sibling matrix: which verifiers accepted/rejected the same tampered
  token; claims scoped to accepting surfaces.
- For weak secret: wordlist class and time bound, secret itself
  handled per program disclosure rules — never published in report
  body beyond what triage needs to verify; fixture forgery evidence.
- For revocation: timeline of logout/change vs acceptance tests.
- Cleanup: forged tokens discarded, sessions revoked, listener keys
  retired.

"Claims are readable" and "expiry is long" are not findings. A tamper
accepted on an endpoint granting no privilege is a lead until a
privileged surface accepts it.

## 7. False-positive guards (look-alikes and how to kill them)

- Tampered token accepted because endpoint is public or auth optional.
  Kill: privilege evidence; compare no-token response.
- Role claim edited but server re-derives role from database. Kill:
  action requiring the claimed role must succeed; claim echo in
  profile response is not privilege.
- `none` accepted by a debug/internal verifier not reachable in
  production scope. Kill: surface reachability and scope check.
- Expired token accepted within documented clock-skew grace. Kill:
  measure window; minutes of skew is standard, days is a finding.
- Audience not checked but all accepting services are same trust
  domain by design. Kill: name the isolation expectation violated,
  or downgrade to hygiene.
- Weak secret cracked from a token signed with a per-environment dev
  key. Kill: confirm issuer/environment; dev-key findings need
  production acceptance evidence.
- Key-steering probe fetched your JWKS but signature still failed.
  That is SSRF-shaped fetch behaviour, not JWT forgery; classify
  honestly, cross-ref `pack-ssrf`.
- Revocation window from caching with short bounded TTL. Kill:
  measure; report window and sensitive-action exposure, scaled.
- Duplicate-claim parser differences with no verifier disagreement in
  practice. Kill: end-to-end acceptance decides.

## 8. Severity & impact calibration

- Critical: unsigned/confused/steered-key forgery accepted for
  arbitrary identity or admin role on production verifiers; weak
  secret enabling the same.
- High: claim tampering across tenant/role boundaries on sensitive
  APIs, audience confusion from low-value to sensitive service,
  reset/invite JWT forgery for fixture-proven account takeover path.
- Medium: expiry/revocation failures with meaningful windows,
  refresh reuse without detection, cross-client token acceptance
  within same product, key-steering fetch without forgery.
- Low: long lifetimes with working revocation, storage in web
  storage without proven XSS, verbose verifier errors, clock-skew
  excess.
- Informative/none: readable claims, standard algorithms with pinned
  verification, documented trust-domain sharing, dev-environment keys
  not accepted in production.

Modifiers: verifier population (one legacy endpoint vs all APIs),
attacker prerequisites (own token vs none), role/tenant reach argued
from claims, key rotation/revocation compensations. Rate privilege
obtained on fixtures plus labelled inference, never the theoretical
maximum the claim names suggest.

## 9. Chaining (what it combines with)

- JWT forgery + admin API → full compromise path; admin action proven
  only on fixture-provisioned admin or argued.
- Token in URL/logs + log access flaw → session theft; exposure and
  acceptance are separate links.
- XSS + web-storage token → harvestable session; XSS via `pack-xss`,
  storage severity raised only with proven execution.
- OAuth ID-token validation flaw (`pack-oauth`) → identity forgery at
  RP; issuance binding there, verification here.
- `jku` steering + SSRF fetcher weakness (`pack-ssrf`) → key fetch
  from internal/attacker locations; classify root cause carefully.
- Revocation failure + password-change expectation (`pack-auth`) →
  persistence after victim remediation.
- Tenant claim trust + IDOR-shaped API (`pack-idor`) → cross-tenant
  access without object checks; two root causes, linked.
- Weak secret shared across environments/services → one crack, many
  verifiers; sibling matrix carries the claim.

Chain discipline: forged identities stay fixtures; every hop beyond
fixture privilege is labelled inference with its basis stated.

## 10. Remediation & retest verification

Expected fix shapes:

- Verifier pins algorithms per issuer, rejects `none` and unexpected
  `alg`, uses maintained JWT libraries with strict validation.
- Key selection from server-side allowlist by `kid`; `jku`/`x5u`/`jwk`
  ignored or restricted to issuer-registered URLs; JWKS fetched over
  TLS with caching and rotation handling.
- Full claim validation: `exp`/`nbf` with bounded skew, `iss`, `aud`
  per service, required claims typed strictly.
- HMAC secrets generated high-entropy, per-environment, rotated on
  suspicion; asymmetric signing preferred for multi-verifier setups.
- Short access-token lifetimes, refresh rotation with reuse
  detection, revocation on logout/password change/grant removal,
  denylist or token-version checks where immediate revocation matters.
- Tokens out of URLs; cookie-carried tokens HttpOnly/Secure/SameSite;
  web-storage tokens avoided for sensitive sessions.

Retest: replay the exact tamper packet against every verifier in the
sibling matrix, not only the reported endpoint; confirm legitimate
tokens from each issuer still pass, expired/revoked now fail, key
rotation does not break active fixture sessions unexpectedly. A fix
in one service with siblings still accepting is a partial fix —
ledger cells updated per verifier, report updated accordingly.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: verifier surface × issuer × verification property
(signature, algorithm, key selection, claims, secret, revocation).
Token type (access/ID/refresh/reset) distinguishes rows.

States:

- `confirmed`: tamper accepted with privilege evidence on fixtures.
- `lead-accepted`: tamper accepted, privilege not yet demonstrated.
- `negative`: probe family run, rejection verified, baseline token
  still accepted. Untested families are not negative.
- `hygiene`: lifetime/storage/error-verbosity observations without
  verification failure; recorded, not inflated.
- `parked-fixture`: needs admin/enterprise-issuer token or second
  tenant unavailable; name the blocker.
- `parked-policy`: cracking or key-fetch probes restricted by
  program rules; cite rule.
- `untested`: verifier inventoried, families not run.
- `out-of-scope`: issuer/verifier excluded; cite rule.

Coverage summary: counts per state plus verifier × property matrix
with gaps visible. "JWT covered" requires signature, algorithm, and
claim rows resolved for every production verifier, with parked
blockers named — decoding one token is not coverage.
