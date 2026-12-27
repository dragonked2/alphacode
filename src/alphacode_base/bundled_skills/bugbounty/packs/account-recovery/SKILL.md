---
name: pack-account-recovery
description: Account recovery decision pack — prove reset-token, enumeration, and recovery-binding failures on your own accounts, or close them with expiry and single-use controls.
---

# Pack: Account Recovery (decision layer)

Companion to `hunt-account-recovery`, which catalogs reset-flow
attacks. This pack decides whether recovery is bound to the account
owner as strongly as login is — token entropy and lifecycle, channel
binding, enumeration resistance, and what recovery does to existing
sessions and factors. Recovery is the front door's spare key; it is
tested like one. All flows run against accounts and inboxes you own.

## 1. Scope & safety gate

- Your own accounts, email addresses, and phone numbers only. Never
  trigger reset emails/SMS/calls to anyone else, including for
  enumeration checks — enumeration is tested with addresses you own
  (registered vs unregistered addresses in your domain), never by
  probing whether a real person's address has an account.
- Token guessing is out of bounds beyond observing structure of
  tokens issued to you; no brute-force against live tokens, even
  your own, beyond a tiny pre-planned invalid-token series to observe
  throttling.
- Host-header and link-poisoning experiments point reset links only
  to domains you control and inboxes you own.
- Recovery completion experiments end with your account restored:
  password reset back, factors re-enrolled, sessions reviewed.
- Stop conditions: reset messages arriving for accounts you do not
  own, support/social-engineering paths (never tested against real
  staff), or any flow that would lock a shared tenant.

## 2. Threat model & invariant

Attacker knows or guesses an account identifier (email/username) but
has neither password nor factor. Recovery must not become a weaker
parallel login.

Invariants to test:

> (a) Reset secrets are unguessable, single-use, short-lived, and
> bound to the account and the request that issued them.
> (b) Requesting recovery reveals nothing about account existence
> beyond what the product intends, in content or timing.
> (c) Completing recovery revokes existing sessions/tokens and
> notifies the owner; it does not silently bypass or reset MFA
> unless that is the documented, notified policy.
> (d) The recovery channel is bound to the account: links/codes go
> only to the registered address/number, and link destinations
> cannot be poisoned via headers or parameters.
> (e) Rate limits bound both request flooding (mail bombing your own
> inbox is the observable) and code guessing.

Failure shapes: predictable/short tokens, tokens that never expire
or survive use, token not bound to account (your token resets your
second account), enumeration via response/timing, host-header link
poisoning, recovery that skips MFA, sessions surviving reset,
recovery codes weaker than the factor (coordinate `pack-mfa`).

## 3. Surface inventory

Inventory recovery entry points and channels:

- Forgot-password flows per client (web, mobile API, legacy), and
  whether they share token logic.
- Channels: email link, email code, SMS/voice code, authenticator
  recovery, backup codes, security questions (flag on sight),
  support-assisted reset as documented.
- Token format from your own resets: length, charset, structure,
  embedded account/timestamp data, URL placement.
- Link construction: host source (configured vs Host header vs
  parameter), path, expiry communicated to user.
- Post-reset behavior: session revocation, MFA state, notification
  emails, forced re-login, API key/token survival.
- Enumeration surfaces: registration, login errors, recovery
  responses — judged as a set, since one leaky surface defeats the
  others.
- Rate-limit behavior observable on your own inbox/account.

Rig: two accounts with inboxes you control, one unregistered address
in your domain, baseline reset captured end-to-end with timestamps.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** Request and complete a reset for account
   A; capture response, email link/code, expiry stated, post-reset
   session/factor state, notifications.
2. **Enumeration differential.** Recovery request for A's registered
   address vs your unregistered address: compare status, body,
   timing (interleaved repeats), and follow-up behavior. Also check
   registration/login surfaces for the same differential.
3. **Token lifecycle.** Reuse the consumed token (must fail); request
   a second token and test whether the first still works; test an
   expired token using the stated window or a clearly old token from
   your earlier baseline. Each is a separate verdict.
4. **Token-account binding.** Present A's fresh token in a reset flow
   naming B (parameter tampering where the flow allows), and B's
   token for A. Completion must bind to the token's account only —
   and both accounts are yours, so success is fully observable and
   reversible.
5. **Token structure assessment.** From several tokens issued to
   you: length, charset, apparent entropy, embedded predictable
   data. Structure argues guessability; guessing itself is not run.
6. **Link poisoning.** Request a reset for A with hostile Host /
   X-Forwarded-Host values pointing at your canary domain; inspect
   the link delivered to your inbox. A poisoned link in your own
   inbox is complete proof; it is never sent elsewhere.
7. **Parameter injection in flow.** Email/username parameter
   variants: duplicate parameters, array forms, whitespace/case
   forms of your addresses, second-address injection shapes —
   judged by which inbox receives the token and which account it
   resets. Only your addresses participate.
8. **MFA interaction.** On your MFA-enrolled account, complete
   recovery and record: is MFA demanded, reset, or bypassed? Are
   backup codes regenerated? Is the owner notified through a second
   channel?
9. **Session/token survival.** Live sessions, API tokens, and
   trusted devices from before the reset: test each against its
   oracle after completion (coordinate `pack-session`).
10. **Rate-limit observation.** Small pre-planned series: repeated
    recovery requests to your inbox (flooding bound), repeated wrong
    codes on your account (guessing bound). Record throttling
    onset; do not push past it.
11. **Client divergence.** Repeat baseline + lifecycle checks on
    mobile/legacy flows; token logic often differs.

Decision rule: each invariant gets a verdict from your-account
evidence; enumeration requires repeatable differential, not one
timing sample.

### Edge cases that change the verdict

- **Recovery via social/SSO identity:** accounts created through SSO
  may acquire a password through recovery, silently adding a login
  path the tenant thought was disabled. Test on your SSO-created
  test account; document tenant policy before rating.
- **Email change pending state:** if an email change is unconfirmed,
  which address receives recovery mail? Old, new, or both decides
  whether a pending change is already a takeover.
- **Username vs email identifier:** flows accepting either may bind
  the token to the identifier supplied rather than the account;
  cross-identifier presentation between your accounts tests this.
- **Deleted/disabled accounts:** recovery resurrecting a deleted
  account, or resetting a disabled one back to active, is a
  lifecycle failure distinct from token flaws.
- **Token in referrer:** reset pages loading third-party resources
  can leak the token URL; check resource origins on your reset page
  without completing a leak to anyone.
- **Code channel downgrade:** email-link accounts offered SMS-code
  fallback at recovery time inherit the weaker channel; inventory
  which channel is offered per account state.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes manipulate your own recovery artifacts; families name the
binding tested.

- **Consumed-token replay:** your used token presented again.
- **Superseded-token use:** first token after second issued.
- **Expired-token use:** clearly aged token from your baseline.
- **Cross-account token presentation:** A's token in B's flow.
- **Host-header variants:** Host / X-Forwarded-Host set to your
  canary domain on your reset request.
- **Duplicate/array parameter forms:** your two addresses in one
  request, delivery inbox decides.
- **Case/whitespace identity variants:** forms of your address that
  might map to your second account.
- **Bounded wrong-code series:** throttling observation on your
  account.
- **Unregistered-address request:** your domain's nonexistent
  address for enumeration control.

Out of bounds: reset requests for others' identifiers, token
guessing campaigns, mail/SMS flooding beyond observation bounds,
support-desk social engineering, and security-question answer
research about real people.

## 6. Proof packet

- Rig: accounts, inboxes, clients; baseline reset timeline.
- Per-invariant verdicts with request/response/email evidence
  (tokens redacted to structure: length, charset, prefix).
- Enumeration differential data: interleaved samples, not anecdotes.
- Link-poisoning email as received in your inbox, headers shown.
- Post-reset state matrix: sessions, API tokens, MFA, notifications.
- Cleanup: passwords/factors restored, outstanding tokens invalidated
  by completing or superseding them.

## 7. False-positive guards

- **"If an account exists" copy** with identical timing is correct
  enumeration resistance; the finding needs a real differential.
- **Long token in URL** is standard for email links; the findings
  are predictability, non-expiry, reuse, and leakage paths, not URL
  placement alone.
- **MFA reset via email recovery** may be documented policy for
  consumer products; report it as policy risk with notification
  evidence, not as a bypass, unless it contradicts stated policy.
- **Rate limiting by CAPTCHA** after N requests is a control; record
  N as observed, do not claim absence from a small series.
- **Reset link host from configuration** that merely reflects your
  legitimate tenant subdomain is not poisoning; canary-domain
  reflection is.
- **Sessions surviving reset** on the resetting device may be
  intended; other devices/tokens surviving is the finding.

## 8. Severity & impact calibration

- **Critical:** token not bound to account, predictable tokens with
  evidenced low entropy, link poisoning delivering valid tokens to
  attacker domain, recovery bypassing MFA contrary to policy.
- **High:** tokens reusable/non-expiring, sessions and API tokens
  surviving reset, enumeration plus weak token/code properties.
- **Medium:** enumeration differential alone, request flooding
  unbounded to victim inbox (observed on yours), code guessing
  throttling weak.
- **Low:** notification gaps, expiry copy mismatches, token structure
  leaking timestamps without predictability.
- Calibrate on identifier knowledge required (email addresses are
  usually known) — recovery flaws rarely get obscurity discounts.

## 9. Chaining

- **Enumeration → targeted recovery attacks:** knowing an account
  exists aims every other recovery flaw; report the pair.
- **Link poisoning → token capture:** victim requests reset, token
  lands on attacker domain; proven with your inbox/canary, never
  sent to a victim.
- **Recovery → MFA bypass → takeover:** joint failure with
  `pack-mfa`; report once, severity from the combination.
- **Session survival → persistence:** reset does not evict attacker;
  coordinate `pack-session`.
- **Email change without step-up → recovery capture:** changing the
  recovery address is recovery-equivalent; step-up matrix from
  `pack-mfa` applies.

## 10. Remediation & retest verification

Expected fixes: high-entropy single-use short-lived tokens bound to
account+request, superseded on reissue; uniform enumeration-resistant
responses; configured link host ignoring request headers; post-reset
revocation of sessions/tokens and owner notification; MFA policy
explicit and enforced; rate limits on requests and code attempts.

Retest protocol:

1. Baseline reset works end-to-end per client.
2. Consumed/superseded/expired tokens rejected; cross-account
   presentation rejected.
3. Enumeration differential closed across recovery, login,
   registration.
4. Host-header variants produce configured-host links in your inbox.
5. Post-reset revocation matrix re-run.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-token-lifecycle-failure` | Reuse/superseded/expired token accepted | Lifecycle experiments |
| `confirmed-binding-failure` | Token resets wrong account (yours) | Two-account proof |
| `confirmed-link-poisoning` | Reset link host attacker-controlled | Email in your inbox |
| `confirmed-enumeration` | Repeatable existence differential | Interleaved samples |
| `confirmed-survival` | Sessions/tokens/MFA state survive reset improperly | Post-reset matrix |
| `recovery-holds` | All invariants verified per client | Per-invariant negatives |
| `policy-risk` | Documented but weak policy (e.g. MFA reset) | Policy + behavior evidence |
| `untested` | Flow/channel inventoried, no experiments | — |

Close the class when every client and channel has a state; web email
link testing alone does not close recovery.
