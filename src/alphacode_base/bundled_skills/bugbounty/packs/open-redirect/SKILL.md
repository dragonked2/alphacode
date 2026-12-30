---
name: pack-open-redirect
description: Open redirect decision pack — prove attacker-controlled destinations survive in trusted flows, or close redirect surfaces with allowlist controls.
---

# Pack: Open Redirect (decision layer)

Companion to `hunt-open-redirect`, which catalogs URL-parsing
bypasses. This pack decides whether a redirect is actually open,
where it sits in a trust flow (login, OAuth, email links), and what
it enables — because a bare redirect to an external site is often
informational, while the same redirect inside an authentication flow
is a credential-theft primitive. Severity lives in placement, not in
the 302.

## 1. Scope & safety gate

- Authorized scope; redirect targets are domains you control or
  reserved example domains. Never redirect to a look-alike of the
  target brand, and never send redirect links to real users.
- Proof ends at observing the Location header / navigation to your
  canary destination. Do not build a credential-harvesting page, even
  a mock one, on the canary domain; a plain marker page suffices.
- Email/SMS link flows are tested only with messages to your own
  addresses/numbers.
- OAuth/SSO redirect experiments use your own client/tenant and
  accounts; authorization codes/tokens in canary URLs are your own
  and are revoked/rotated after capture.
- Stop conditions: a flow emails or messages anyone else, or a
  redirect carries a live token belonging to a session you do not
  own.

## 2. Threat model & invariant

Applications redirect after login, logout, email verification,
password reset, OAuth authorization, language/region selection, and
outbound-link warnings. If the destination is attacker-controlled
without validation, the trusted domain becomes a launchpad: victims
check the first domain, not the final one.

Invariant to test, per redirect surface:

> Post-action redirects go only to destinations the application
> chose: relative paths, or absolute URLs on an allowlist of hosts,
> validated after full URL decoding and parsing — in every flow,
> including error paths.

Failure shapes:

| Shape | Meaning |
|---|---|
| Unvalidated absolute URL | Any external destination accepted |
| Parser differential | Validator and browser disagree (backslashes, schemes, @-authority, whitespace/control chars) |
| Allowlist weakness | Substring/suffix matching admits attacker hosts (`target.com.evil.example`, `evil-target.com`) |
| Open subdomain trust | Any subdomain allowed, including user-content or takeover-prone ones |
| Scheme injection | `javascript:`/`data:` destinations in href-style redirects (XSS-adjacent) |
| Stored redirect | Destination stored in profile/settings and used later in trusted flows |
| Header-based redirect | Destination from Host/X-Forwarded-Host (see `pack-headers`) |

Placement classes, ascending: standalone redirector, post-logout,
post-login, email-link landing, OAuth/SSO callback parameter. The
same technical failure rates differently per class.

## 3. Surface inventory

Inventory redirect parameters and flows:

- `next`/`return`/`redirect`/`url`/`continue`/`callback` parameters
  on login, logout, signup, verification, reset, and consent pages.
- OAuth/OIDC `redirect_uri` handling and post-authorization
  destinations; SAML RelayState (coordinate with `pack-saml`).
- Email-link landings: verification, invite, magic-link, unsubscribe
  flows that continue to a parameterized destination.
- Outbound-link interstitials and click trackers (`/out?u=...`).
- Language/region/store switchers, mobile deep-link fallbacks,
  app-to-web handoffs.
- Error paths: failed login/consent redirects, which often validate
  less than success paths.
- Stored destinations: profile website fields, webhook/test URLs,
  post-action settings.

For each: flow placement class, authentication required to trigger,
whether a victim must be logged in, whether tokens/codes ride the
redirect, and the legitimate destination grammar (relative only?
allowlisted hosts?).

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** Legitimate destination; capture status,
   Location, and any interstitial. Also a relative-path destination
   to learn the intended grammar.
2. **External canary.** Absolute URL to your canary domain. Landing
   there proves openness at this surface; an interstitial warning is
   a mitigation to record, not a failure to report as-is.
3. **Allowlist probes.** If external is rejected, test matching
   weaknesses one at a time: suffix host, prefix host, allowed host
   as subdomain of canary, allowed host in path/query/userinfo
   positions. Each is a separate hypothesis.
4. **Parser-differential probes.** Backslash forms, scheme-relative
   forms, whitespace/control-character prefixes, @-authority forms —
   judged by where the *browser* lands, not what the Location header
   looks like. Verify in a real browser profile you control.
5. **Scheme probes.** Non-HTTP schemes where the redirect is rendered
   as a link or meta refresh; inert marker only, in your own browser.
6. **Flow placement tests.** Repeat the winning probe inside the
   sensitive flows: post-login (logged in as your account), email
   link to your address, OAuth with your client. Record what rides
   along (session state, codes, tokens — yours).
7. **Error-path variants.** Failed login/consent with the redirect
   parameter; validation often differs.
8. **Stored destination.** Store canary destination in your profile/
   settings; trigger the flow that consumes it; check whether
   validation happens at store time, use time, or never.
9. **Subdomain trust check.** If subdomains are allowlisted, note
   which subdomains host user content or are claimable; do not claim
   or take over anything — the trust breadth is the observation,
   argued with inventory evidence.

Decision rule: confirmed open when a browser lands on your canary
domain (or executes an inert scheme marker) via a destination the
attacker fully controls, with baseline grammar on record.

### Edge cases that change the verdict

- **Mobile deep-link fallback:** web redirect that hands off to an
  app scheme with attacker destination can bypass browser warnings;
  test with your device/profile and canary destination.
- **Redirect after error in OAuth:** error responses carrying the
  destination parameter often skip validation applied to success;
  your client, your error, canary landing.
- **Fragment-carried destinations:** destinations in URL fragments
  are client-side; a page that reads the fragment and navigates is
  still an open redirect, judged by browser landing.
- **Meta refresh / JS navigation:** non-302 redirects evade header
  checks; inventory pages that navigate from parameters.
- **Allowlisted host with open path:** redirect to an allowed host's
  own redirector chains to anywhere; the chain's final landing is
  the verdict.
- **Unicode homograph hosts:** visually identical destinations are a
  phishing amplifier; proof uses your canary, the homograph point
  is argued, never registered.

- **Redirect parameter in POST body:** form-posted destinations are
  missed by query-only inventories; login forms especially.
- **Double-redirect chains on-host:** two individually validated
  hops composing into an external landing; follow the full chain.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Destinations always point at your canary domain or reserved example
hosts; families name the parsing trick.

- **Plain absolute URL** to canary.
- **Scheme-relative URL** (`//canary/...`).
- **Backslash variants** browsers normalize to slashes.
- **Authority confusion:** allowed host in userinfo position, canary
  as real host.
- **Suffix/prefix host forms:** allowed string as subdomain label or
  prefix of canary host.
- **Whitespace/control-char prefixed** destinations.
- **Encoded separators** single/double, where decoding order is the
  question.
- **Non-HTTP scheme** inert marker, link-rendered surfaces only.
- **Relative-path escape:** `../` and absolute-path forms leaving
  the intended app area (same-host, lower class).

Out of bounds: brand look-alike domains, live phishing pages,
sending links to users, and token capture from sessions you do not
own.

## 6. Proof packet

- Surface entry: flow, placement class, parameter, legitimate grammar.
- Baseline redirect capture.
- Winning destination value, response Location, and browser landing
  evidence on your canary domain.
- Placement proof: the flow context (post-login as your account,
  email to your address, OAuth with your client) and what rode along.
- Failed families, for fix verification.
- Impact statement tied to placement: what a victim would see and
  trust at each step, without claiming a phish was run.

## 7. False-positive guards

- **Interstitial warning** naming the external destination is a
  mitigation; report residual risk only if the warning is bypassable
  or absent in sensitive flows.
- **User's own stored destination** redirecting only themselves is
  self-redirect; victim delivery (link an attacker can send) is
  required for the finding.
- **Allowlisted partner domains** by design: check whether the
  partner host is actually attacker-controllable before claiming.
- **Relative redirects** staying on-host, even to sensitive paths,
  are a different class (forced browsing/CSRF-adjacent), not open
  redirect.
- **Location header oddity without browser landing:** if browsers
  normalize back on-host, there is no open redirect; verify landing.
- **Logout redirect to IdP** and similar federation destinations are
  configuration, judged by whether attackers can alter them.

## 8. Severity & impact calibration

- **High:** open redirect in OAuth/SSO flow enabling code/token
  leakage to attacker destination (proven with your client), or
  post-login redirect combined with credential-prompt trust.
- **Medium:** post-login/email-link open redirect without token
  leakage, allowlist bypass requiring parser tricks, stored redirect
  delivered to victims.
- **Low:** standalone redirector with interstitial absent but no
  trust flow, post-logout redirect, same-host path escape.
- **Informational:** interstitial-protected external redirects,
  self-only stored destinations.
- Programs vary widely on redirect severity; the packet's placement
  and token-riding evidence is what moves a report between tiers.
  Never claim phishing impact beyond the trust mechanics evidenced.

## 9. Chaining

- **Redirect + OAuth:** `redirect_uri` validation failure leaking
  codes; the authorization specifics belong to `hunt-oauth`, this
  pack proves destination control.
- **Redirect + login CSRF/session:** post-login landing on attacker
  page that continues the attack; cross-reference `pack-csrf`.
- **Redirect + email trust:** verification/reset links landing
  externally; the email's trusted sender is the multiplier.
- **Scheme redirect → XSS:** `javascript:` destinations in rendered
  links; hand execution proof to the XSS surface, keep destination
  control here.
- **Subdomain trust + takeover/user content:** allowlist breadth
  making the redirect effectively open; argued from inventory, no
  takeover performed.

## 10. Remediation & retest verification

Expected fixes: relative-path-only destinations; strict allowlist
with parsed-host comparison; validation after decoding, rejecting
backslashes/control characters/non-HTTP schemes; interstitials for
genuine outbound links; validation at use time for stored
destinations.

Retest protocol:

1. Baseline legitimate destinations still work in each flow.
2. Winning probe and all failed families now rejected or landed
   on-host, verified in browser.
3. Error-path variants re-run.
4. Stored canary destination neutralized at use time.
5. OAuth/SSO destination handling re-checked with your client.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-open-sensitive-flow` | Canary landing in login/OAuth/email flow | Placement proof |
| `confirmed-open-standalone` | Canary landing, no trust flow | Landing evidence |
| `confirmed-allowlist-bypass` | Parser/matching trick reached canary | Family + landing |
| `interstitial-mitigated` | External allowed with warning | Warning capture |
| `allowlist-holds` | All families rejected/on-host | Probe negatives |
| `relative-only` | Grammar enforced to relative paths | Baseline + negatives |
| `self-only` | Stored destination affects only owner | Delivery analysis |
| `untested` | Redirect surface inventoried, no probes | — |

Close the class when every redirect parameter has a state per flow;
the same parameter in login and logout flows is two entries.
