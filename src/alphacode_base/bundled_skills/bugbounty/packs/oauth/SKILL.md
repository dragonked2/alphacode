---
name: pack-oauth
description: Decision pack for OAuth/OIDC — flow and binding invariants, redirect/state/PKCE gates, account-linking proof, severity and ledger states above hunt-oauth.
---

# Pack: OAuth 2.0 / OpenID Connect

This pack is the decision layer for delegated authorization and
federated login. `hunt-oauth` owns redirect, state, and grant
technique (and SAML, which is a sibling protocol with its own hunt
skill); `pack-jwt` owns token-format attacks; `pack-auth` owns the
session the flow creates. This file owns binding invariants: which
party, client, account, and request each artifact must be tied to, and
what proof a broken binding requires.

Decision summary:

| Question | Answer rule |
|---|---|
| Loose redirect_uri matching — finding? | Only with a code/token delivery path to attacker. |
| Missing state — finding? | Only if login CSRF actually binds victim to attacker. |
| Code replay works? | Finding; measure window and client binding. |
| Email-match auto-linking? | Finding when attacker can claim the email first. |
| Implicit flow present? | Policy/risk note unless token leakage is shown. |

## 1. Scope & safety gate

- Use identity-provider accounts and relying-party accounts you own.
  Register test clients only where the program permits; never register
  lookalike clients to phish real users, and never send authorization
  links to anyone but your fixtures.
- Authorization codes, tokens, and refresh tokens in evidence are
  redacted; tokens obtained for your fixtures are revoked after proof
  where the product supports it.
- Do not test against third-party IdPs beyond the target's own
  integration behaviour; the IdP's own endpoints are usually out of
  scope even when the target's client configuration is in scope.
- Account-linking tests use two fixture identities you control on both
  sides; never link, merge, or unlink accounts involving real users.
- Redirect probes point at listener domains you control; no open-
  redirect chains through third-party sites to "prove" delivery.
- Consent-screen tests stay within your fixtures; no consent phishing
  of real users, no scope-escalation requests against production
  clients beyond what your own authorization grants.
- Respect program rules on SSO tenants, enterprise IdP testing, and
  client-registration features; park what you cannot provision.

Gate output: IdP/RP fixtures, client types in scope, permitted grant
types, listener domains, token handling and revocation plan.

## 2. Threat model & invariant

Invariant: every artifact — authorization request, code, ID token,
access token, refresh token — is bound to the client it was issued
for, the user who consented, the redirect destination registered for
that client, the browser session that started the flow, and the
scopes consented to. Breaking any binding is the bug class; the
report names the binding.

Bindings and their failures:

- Redirect binding: code/token delivered only to exact registered
  redirect URIs; loose matching (prefix, subdomain wildcard, path
  traversal, parser confusion) leaks artifacts to attacker origins.
- Session binding (state/nonce): response tied to the browser session
  that initiated; absence enables login CSRF — victim logged in as
  attacker, or attacker session bound to victim identity.
- PKCE binding: code exchange requires the verifier matching the
  challenge from the authorization request; downgrade (plain, omitted,
  not enforced for public clients) enables code interception use.
- Client binding: code/token usable only by the client it was issued
  to; cross-client redemption and confused-deputy flows break tenant
  and app isolation.
- Account binding: federated identity linked to local account by
  stable subject identifier, not by mutable/unverified email; auto-
  linking on email match enables pre-hijack and takeover.
- Scope/audience binding: token accepted only by intended resource
  servers, for consented scopes; audience confusion turns a token for
  a low-value app into API access elsewhere.
- Lifetime binding: codes single-use and short-lived, refresh tokens
  rotated/revocable, logout actually ends RP and, where promised,
  IdP sessions.

Attacker model: web attacker who can get a victim to visit a crafted
authorization link, operate their own client/account at the IdP, or
intercept a code via redirect/Referer/logs. If exploitation needs the
victim's password or MFA, it is not an OAuth finding.

## 3. Surface inventory (where it hides, signals)

Inventory integrations, not endpoints. For each: role (IdP, RP,
resource server), client types, grant types, linking policy.

Surfaces:

- "Sign in with X" buttons, enterprise SSO (OIDC), social login.
- Developer platform: app registration, OAuth consent, API tokens
  issued via authorization flow, webhook signing tied to grants.
- Mobile app auth: custom-scheme/deep-link redirects, embedded
  webviews, PKCE presence, app-link verification.
- CLI/device flows: device code grant, loopback redirects.
- Account settings: linked identities, connected apps, grant revocation.
- Tenant provisioning: domain-claim SSO, IdP metadata/discovery import
  (fetcher risk cross-ref `pack-ssrf`).
- Token endpoints, introspection, userinfo, JWKS/discovery documents.
- Logout endpoints, front/back-channel logout, session management.
- Legacy grants still enabled: implicit, password, client credentials
  for user data, long-lived refresh without rotation.

Signals: redirect URIs with wildcards or shared domains; state absent
or static; PKCE optional for public clients; email-based linking
copy in help docs; codes accepted twice in your own flow; tokens in
URL fragments logged by analytics; discovery document advertising
grants the UI never mentions; multiple clients sharing one secret or
one redirect domain.

Prioritize: account linking > redirect binding on login clients >
login CSRF > code replay/cross-client > scope/audience confusion >
legacy grant hygiene.

## 4. Detection workflow (ordered experiments, controls)

Fixtures: IdP identity I1, RP account R1 linked to I1; second pair
I2/R2 unlinked; attacker client or second RP client if registration
is permitted; listener domain for redirect delivery.

Ordered experiments:

1. Baseline flow capture: authorization request, consent, code
   delivery, token exchange, session creation; record state, nonce,
   PKCE, scopes, redirect URI, token lifetimes and audiences.
2. Redirect matching: variations against your listener (subdomain,
   path suffix/prefix, trailing slash, encoding, userinfo, fragment,
   open-redirector on allowed host if one exists in scope). Verdict
   requires code/token actually delivered to listener, not merely an
   error page redirect.
3. State/nonce: omit, replay across sessions, fixate a known value;
   then login-CSRF simulation between fixtures: attacker-initiated
   flow completed in victim fixture browser, check whose account the
   victim session holds.
4. PKCE: omit challenge, plain method, wrong verifier, verifier from
   a different flow; public vs confidential client behaviour.
5. Code lifecycle: replay same code, exchange after delay, exchange
   with different client credentials, exchange with different
   redirect_uri than authorization step.
6. Account linking: register RP account with email E (unverified),
   then federated login asserting E from your IdP fixture; reverse
   order; email change at IdP then login; subject-identifier stability
   across email changes.
7. Scope/audience: request broader scopes than client normally gets,
   use token at sibling resource server/API, userinfo vs API audience.
8. Refresh/logout: refresh rotation and reuse detection, revocation
   on password change and grant removal, RP logout vs IdP session
   survival, connected-app disconnect effect on tokens.
9. Mobile/device specifics where in scope: custom-scheme hijack
   simulation with your own app, device-code phishing shape assessed
   on fixtures only.

Controls: baseline flow re-run between tamper tests; each artifact
labelled by flow so cross-flow replay is unambiguous; victim-fixture
browser holds no attacker cookies except where the attack itself
plants them.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by binding tested; concrete strings in `hunt-oauth`.

- Redirect variants: host/path/encoding/parser differentials aimed at
  your listener; chained open redirect on allowed host where in scope.
- State/nonce probes: omission, fixation, cross-session replay,
  predictable-value sampling from your own flows.
- PKCE probes: omission, plain downgrade, mismatched verifier,
  challenge transplant between flows.
- Code probes: replay, expiry, cross-client exchange, redirect_uri
  mismatch at token endpoint.
- Linking probes: unverified-email pre-registration, IdP email claim
  variations (verified flag handling), subject vs email keying.
- Scope probes: scope addition, scope omission defaults, audience
  substitution across your own tokens and sibling APIs.
- Token leakage probes: Referer leakage to your listener from pages
  receiving codes/tokens, fragment handling, log/analytics exposure
  in your own session data.
- Refresh probes: reuse after rotation, use after revocation/logout/
  password change, cross-client refresh.
- Consent probes: scope display vs granted scope mismatch on your
  fixture consent; client name/logo spoofing only via your own
  registered client where permitted.

Forbidden in this pack: phishing real users, registering deceptive
clients for use against others, intercepting others' codes, testing
third-party IdP internals, consent-fatigue or device-code social
engineering. Delivery is proven to your listener and fixtures only.

## 6. Proof packet (exact artifacts required to claim)

- Integration map: IdP, RP, client type, grant, linking policy as
  observed; which binding failed, named explicitly.
- Baseline flow transcript: authorization request through session,
  artifacts labelled and redacted.
- Tamper transcript: single binding changed, result showing code/token
  delivered to listener, session bound to wrong account, or token
  accepted by wrong client/audience.
- End-state evidence: whose account the resulting session controls,
  proven by an authenticated action on a fixture; or token accepted
  at resource server with scope shown.
- Prerequisites: victim action required (visit link, consent, none),
  attacker assets needed (own client, own IdP account, open redirect).
- Lifetime/replay measurements where relevant: code reuse count,
  expiry window, refresh reuse behaviour.
- Cleanup: grants revoked, linked fixtures unlinked, tokens revoked.

A redirect that merely errors, a missing state parameter without
login-CSRF demonstration, or an email-linking theory without the
two-fixture sequence is a lead, not a finding.

## 7. False-positive guards (look-alikes and how to kill them)

- Wildcard redirect on a domain with no attacker-controllable
  subdomain or open redirect. Kill: delivery to your listener or a
  concrete takeover/redirect primitive; otherwise risk note.
- State absent but flow bound by PKCE, nonce, or session cookie
  checks that actually stop login CSRF. Kill: run the two-fixture
  login-CSRF simulation; behaviour decides.
- Email auto-linking where IdP email is verified and RP account email
  was verified before linking, with notification. Kill: pre-hijack
  sequence must actually land control; policy may be sound.
- Code replay within a tiny race window with token revocation on
  reuse detection. Kill: measure; single-use enforcement with
  revocation is the standard working.
- Implicit flow on a legacy client with tokens only to exact
  redirects and short lifetimes. Kill: leakage evidence required for
  more than hygiene severity.
- Scope addition ignored by server despite consent screen showing it.
  Kill: token introspection/API behaviour decides granted scope.
- Cross-client token acceptance where clients are same trust domain
  by design (first-party suite). Kill: audience/trust-boundary
  argument must name the isolation expectation violated.
- Logout not ending IdP session, where product documents RP-only
  logout. Kill: promise vs behaviour; shared-device risk may still
  be low if session controls exist.

## 8. Severity & impact calibration

- Critical: account takeover via linking/pre-hijack or redirect code
  theft on a login client with no victim interaction beyond visiting
  a link; cross-tenant client confusion yielding other tenants' data.
- High: login CSRF binding victim to attacker account with data-
  planting impact, PKCE absence exploitable via code interception on
  mobile/public clients, refresh-token reuse without detection after
  theft-shaped prerequisites, audience confusion to sensitive APIs.
- Medium: redirect looseness requiring an open-redirect chain,
  code replay window, scope escalation within own account to
  sensitive scopes, grant revocation not killing refresh tokens.
- Low: state/nonce weaknesses with compensating bindings, implicit
  legacy hygiene, consent display mismatch without scope gain,
  RP-only logout surprises.
- Informative/none: exact-match redirects with theoretical parser
  concerns unproven, verified-email linking with notifications,
  documented trust-domain token sharing.

Modifiers: victim interaction, client population (all users vs one
enterprise tenant), whether attacker needs own registered client,
token lifetime and revocation. Rate the account/data gained, not the
spec clause violated; cite the clause as support, not as severity.

## 9. Chaining (what it combines with)

- Open redirect (`hunt-open-redirect`) + loose redirect matching →
  code delivery; both links proven to listener.
- Pre-hijack registration (`pack-auth`) + email auto-linking →
  takeover when victim first federates.
- Code leakage via Referer/logs + PKCE absence → exchange by
  attacker client.
- Login CSRF + stored content/payment method planting → victim
  operates attacker account; impact argued from product features.
- Audience confusion + IDOR-shaped API (`pack-idor`) → cross-app
  data access; authorization root causes separated.
- JWKS/discovery fetch + SSRF (`pack-ssrf`) → IdP impersonation
  path; fetcher proof follows SSRF pack, binding claim here.
- JWT validation flaws (`pack-jwt`) inside ID token handling →
  identity forgery; format proof there, account impact here.
- Grant revocation failure + connected-app XSS or token leak →
  persistence beyond disconnect.

Chain discipline: each binding failure proven on fixtures; no real
user consent, inbox, or browser is part of any demonstration.

## 10. Remediation & retest verification

Expected fix shapes:

- Exact redirect URI matching, no wildcards for login clients,
  registered URIs reviewed, open redirectors removed from allowed
  hosts.
- State and nonce generated per flow, bound to session, verified;
  PKCE required (S256) for public and preferably all clients.
- Codes single-use, short-lived, bound to client, redirect URI, and
  PKCE challenge; reuse triggers token revocation.
- Linking by stable subject identifier; email-based linking only with
  verified emails both sides, explicit user confirmation, and
  notification; pre-registered unverified accounts cannot capture
  federated identities.
- Audience/scope enforcement at resource servers; refresh rotation
  with reuse detection; revocation on disconnect/password change.
- Legacy grants disabled; tokens out of URLs; Referer policy on
  callback pages.

Retest: baseline flow still completes for fixtures; each tamper from
the proof packet now fails at the binding it broke; linking sequence
rerun in both orders; connected-app disconnect kills refresh. Check
mobile/deep-link and enterprise SSO variants separately — fixes often
land on web client only. Record client IDs/config versions observed.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: integration/client × binding (redirect, state/nonce,
PKCE, code lifecycle, linking, scope/audience, refresh/logout) ×
surface (web/mobile/device). SAML rows live under its own hunt skill
unless the program groups them; do not merge verdicts.

States:

- `confirmed`: binding failure with end-state evidence on fixtures.
- `lead-config`: risky configuration observed, exploitation path not
  completed (e.g. wildcard without delivery primitive).
- `negative`: tamper workflow run, binding held, baseline intact.
- `policy-accepted`: behaviour confirmed, documented as intended
  trust model; recorded to prevent re-hunting.
- `parked-fixture`: needs enterprise tenant, client registration, or
  mobile build unavailable; name the blocker.
- `parked-policy`: third-party IdP behaviour out of scope or consent
  testing restricted; cite rule.
- `untested`: integration inventoried, bindings not exercised.
- `out-of-scope`: excluded integration; cite rule.

Coverage summary: counts per state plus linking and redirect rows for
every login client called out. "OAuth covered" requires those two
bindings resolved on each login integration, with parked blockers
named — a discovery-document read is not coverage.
