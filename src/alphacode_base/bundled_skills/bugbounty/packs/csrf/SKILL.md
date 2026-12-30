---
name: pack-csrf
description: CSRF decision pack — prove a state change was forgeable cross-site, or close the surface with controls that actually bind intent.
---

# Pack: CSRF (decision layer)

Companion to `hunt-csrf`, which catalogs token-bypass and SameSite tricks.
This pack does not repeat that catalog. It decides, per state-changing
endpoint, whether intent was bound to the request — and what evidence
separates a forgeable action from a merely tokenless one.

## 1. Scope & safety gate

- Test only endpoints in the authorized scope, as your own test account.
  The "victim" in every experiment is an account you control; the
  "attacker page" is a page you host or a local file you open.
- Choose reversible state changes for proof: a display name, a
  notification toggle, a canary note. Never prove with email/password
  change, payout details, role grants, or deletions on a real account —
  if the only forgeable action is destructive, prove forgeability on the
  mildest sibling action sharing the same protection mechanism, then
  argue by mechanism, and say so explicitly in the report.
- Do not send forged requests to other users, and do not embed a live
  PoC anywhere a third party could trigger it. PoCs stay local or on an
  unlisted page you control, and are torn down after capture.
- Rate: one forged request per hypothesis. CSRF proof is binary; volume
  adds risk, not evidence.
- Stop conditions: the action affects billing, sends mail/SMS to others,
  or cannot be reverted from the same account. Record the stop, do not
  improvise around it.

## 2. Threat model & invariant

Attacker controls a page the victim visits while authenticated. The
browser attaches ambient authority (cookies, and in some setups client
certificates or IP-based trust). The attacker cannot read cross-origin
responses (that is CORS territory) and cannot set arbitrary headers on a
simple request.

Invariant to test, per endpoint:

> A state change executes only if the request carries evidence of the
> account holder's intent that a cross-site page cannot produce:
> an unguessable per-session/per-request token, a custom header, a
> SameSite cookie policy that withholds the session cross-site, or a
> re-authentication step — and that evidence is actually verified
> server-side.

Failure modes are distinct and must not be conflated:

| Failure | Meaning | Typical severity driver |
|---|---|---|
| No mechanism at all | Token absent, cookie sent cross-site | Action sensitivity |
| Mechanism present, not verified | Token field exists, server ignores it | Same as none, plus false assurance |
| Mechanism verified weakly | Token not bound to session, predictable, or accepted empty/static | Depends on attacker obtaining a valid token |
| Cookie policy gap | SameSite=Lax but state change on top-level GET; or None without token | Reachability of the forged request |
| Origin check gap | Referer/Origin validated only when present, or substring-matched | Attacker suppresses or spoofs the header |

## 3. Surface inventory

Build the inventory before sending anything forged. For each candidate
record: method, path, state changed, sensitivity, auth mechanism,
cookie attributes (SameSite, Secure, domain scope), token presence and
where it travels (form field, header, cookie), and whether the action
is reachable by GET.

Prioritize by impact × forgeability:

1. Account-security actions: email, password, MFA enrollment/removal,
   API key creation, session revocation, recovery settings.
2. Money and entitlement: payout destination, plan change, credit
   transfer, coupon/credit redemption.
3. Privilege and sharing: role assignment, invite acceptance, sharing
   grants, webhook URL registration.
4. Content and identity: profile fields, posts, follows, likes —
   usually low alone, relevant as chain links.
5. Login CSRF surface: the login form itself (forces victim into the
   attacker's account; impact is whatever the victim then enters).

Note sibling endpoints sharing a framework/middleware: one verified
mechanism usually covers a family, and one gap usually repeats. The
inventory, not the payload, is where coverage is won.

Also record non-cookie ambient authority: intranet/IP allowlists,
basic-auth realms, and SSO sessions that silently re-authenticate.
A tokenless internal action reachable from a victim browser is CSRF
even with no session cookie involved.

## 4. Detection workflow (ordered experiments, controls)

Run in order; each step has a control so a negative means something.

1. **Baseline (control).** Perform the action legitimately as account A.
   Capture request, response, and the resulting state read-back. This
   proves the action works and gives the exact request shape.
2. **Token necessity.** Replay the baseline with the token removed,
   then with a garbage token, then with account B's token. If any
   succeeds, the mechanism is absent or unverified — but this alone is
   not yet CSRF; it is a missing check reachable by the account holder.
3. **Cross-site delivery.** From an attacker page on a different
   origin, trigger the same change on account A (logged in, in the same
   browser profile) using only what a cross-site page can do: form POST,
   top-level GET navigation, or simple-request fetch. Read back state
   as A through a separate legitimate request.
4. **Cookie-policy check.** If step 3 fails, determine why: was the
   cookie withheld (SameSite), or sent but rejected (token/origin)?
   Inspect which cookies actually rode along; a withheld cookie with a
   GET-based action may still fall to top-level navigation under Lax.
5. **Origin/Referer dependence.** If rejection seems header-based,
   repeat step 3 with the header suppressed (referrer-policy on the
   attacker page) and from a look-alike subdomain you control if scope
   permits. Validation that passes when the header is absent is a gap.
6. **Token binding.** If a token is required, test whether it is bound
   to the session (B's token in A's request), rotates, is predictable
   across sessions, or is accepted from a cookie the attacker can set
   via a sibling subdomain (double-submit weakness). Each is a separate
   hypothesis with its own control.
7. **Method and content-type variants.** Only if the above fail:
   method override headers, GET twin of a POST action, simple
   content-types for JSON endpoints. These test whether the protection
   is attached to the route or to one representation of it.
8. **Re-authentication boundary.** For sensitive actions, check whether
   a recent-password prompt actually gates the forged variant, or only
   the UI flow. A forged request that skips the prompt the UI shows is
   the finding; one that hits the same prompt is a control working.

Decision rule: CSRF is confirmed only when step 3 (or a variant that a
real cross-site page can produce) changes A's state, with step 1 as
control and a read-back proving the change. Anything less is a lead.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are delivery shapes, not payload catalogs; `hunt-csrf` holds the
bypass details. Use canary values unique per run (e.g. display name
`csrf-canary-<random>`) so read-back is unambiguous.

- **Form POST canary:** auto-submitted cross-origin form carrying the
  canary value; the classic simple request.
- **Top-level GET canary:** navigation to a state-changing GET URL;
  tests the Lax top-level exception.
- **Simple-request fetch canary:** `text/plain` body shaped to be
  parsed as the target format; tests JSON endpoints that skip preflight
  and token checks.
- **Token-ablation family:** removed / empty / garbage / other-session /
  static token — five distinct probes, five distinct conclusions.
- **Header-suppression family:** no Referer, no Origin where the
  browser allows, to test fail-open validation.
- **Login CSRF canary:** forged login into your own second account,
  then verify the browser session is that account and nothing of a real
  user's was touched.

Never use a canary value that is itself harmful (a real third-party
email, a live webhook). The canary proves state changed; it must be
worthless to anyone else.

## 6. Proof packet

A report-ready packet contains:

- The legitimate baseline request/response and state before.
- The attacker page source (or its essential form/fetch) and its origin,
  showing it is genuinely cross-site relative to the target.
- The forged request as sent by the browser, including which cookies
  rode along and their SameSite attributes.
- State read-back after, showing the canary value, plus the revert.
- Which invariant failed, in one sentence: absent, unverified, weakly
  bound, cookie-policy gap, or fail-open origin check.
- The sensitivity argument: what the same mechanism protects beyond
  the canary action, evidenced by inventory siblings, not assertion.
- Explicit statement of what was not tested (e.g. destructive sibling
  argued by mechanism, not executed).

Screenshots alone are not proof; the request pair plus read-back is.

## 7. False-positive guards

- **Self-CSRF:** tokenless replay from your own tooling (curl with your
  cookie) proves a missing check, not cross-site forgeability. Without
  cross-site delivery, downgrade to a hardening note.
- **SameSite already mitigates:** if the session cookie is Strict, or
  Lax with a POST-only action, and no subdomain attacker position
  exists, a missing token may be defense-in-depth, not a finding.
  Check cookie domain scope before concluding: a cookie scoped to the
  parent domain is same-site from any subdomain.
- **Custom-header requirement:** an endpoint requiring a non-simple
  header forces preflight; if CORS does not allow the attacker origin,
  the request never lands. Verify preflight behavior before claiming.
- **Token in a header the form cannot set** is a working control even
  if no form field exists — inventory where the token travels.
- **Idempotent or no-op actions:** a forgeable "mark as read" with no
  downstream effect is informational at most.
- **Re-auth or confirmation interstitial** on the forged path means the
  invariant held; do not report the UI's absence of a token instead.
- **GET that only renders a confirmation** is not state change; follow
  the flow to the actual mutation.

## 8. Severity & impact calibration

Calibrate on the most sensitive action sharing the failed mechanism,
discounted by delivery constraints:

- **Critical/High:** forgeable email/password/MFA change, payout or
  role change, API key creation — account takeover or money movement
  from a single page visit, no interaction beyond visiting.
- **Medium:** forgeable sharing/invite/webhook changes, content
  actions with reputational or downstream effect, login CSRF into an
  account where victim-entered data is valuable.
- **Low:** profile/content canaries with no chain, actions requiring
  unusual victim state (specific page open, recent re-auth window).
- Discount for: required user interaction beyond visiting (click on a
  confirmation the attacker cannot suppress), short session lifetime,
  SameSite=Lax forcing top-level navigation (visible, but still
  forgeable — small discount, not dismissal).
- Do not inflate by chaining to hypothetical XSS; if a subdomain XSS
  is required to read the token, that XSS is the primary finding and
  CSRF is its impact multiplier.

## 9. Chaining

- **CSRF → account takeover:** forgeable email change plus password
  reset to the new address; prove the first link, describe the second
  from the product's own flow, do not execute takeover on any account
  but your own pair.
- **CSRF → stored content:** forgeable profile/post fields that render
  elsewhere become stored XSS delivery if output encoding fails there;
  that second failure needs its own proof.
- **Subdomain position → CSRF:** a compromised or XSS-able subdomain
  defeats SameSite and double-submit; report the position and the
  forged action as one chain with two links.
- **Login CSRF → data capture:** victim operates inside attacker's
  account; impact is data the victim enters, so severity follows the
  product's data sensitivity.
- **CSRF + open redirect / OAuth flow:** forged authorization or
  consent actions; hand the OAuth specifics to `hunt-oauth` and keep
  this pack's claim to the forgeability link.
- Chains must name the precondition each link needs; a chain whose
  middle link is assumed is two leads, not one finding.

## 10. Remediation & retest verification

Expected fixes, in order of strength: synchronizer token verified
server-side and bound to session; custom-header requirement for APIs;
SameSite=Lax/Strict as defense-in-depth (not sole control for GET
mutations); Origin/Referer validation that fails closed; re-auth for
sensitive actions; converting state-changing GETs to POST.

Retest protocol:

1. Re-run the exact forged delivery from the proof packet; it must now
   fail, and state read-back must show no canary.
2. Re-run the legitimate baseline; the action must still work for the
   account holder (a fix that breaks the feature is not verified).
3. Re-run token ablation (removed/garbage/other-session) to confirm
   verification, not just presence.
4. Spot-check two inventory siblings sharing the mechanism; a fix
   applied to one route only is a partial fix, reported as such.
5. Confirm cookie attributes did not regress (SameSite not loosened to
   make the fix "work").

## 11. Coverage ledger states

Record one state per inventoried endpoint; "tested CSRF" without a
state is not coverage.

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-forgeable` | Cross-site delivery changed state | Proof packet (§6) |
| `mechanism-verified` | Token/header/origin check rejected forged and ablated requests | Baseline + failed forged + failed ablation |
| `cookie-policy-mitigated` | No token, but cookie withheld cross-site and no GET/subdomain path | Cookie attributes + failed delivery + GET check |
| `reauth-gated` | Forged request hit re-authentication | Forged request + prompt response |
| `not-state-changing` | Endpoint reviewed, no mutation | Inventory note |
| `blocked-stop-condition` | Proof would be destructive/irreversible | Stop reason + sibling argued by mechanism |
| `untested` | In inventory, no experiments yet | — |

A surface is closed for this class when every state-changing endpoint
is in a state other than `untested`, and every
`cookie-policy-mitigated` entry has its GET and subdomain paths checked.
