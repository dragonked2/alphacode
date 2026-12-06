---
name: hunt-open-redirect
description: Open redirect — parameter manipulation, path-based, host header, JavaScript location. Chains to OAuth abuse, phishing, ATO.
---

# OPEN REDIRECT HUNTING — 3 BULLETS MAX

**Core:** Redirect to attacker-controlled domain. Chains to OAuth abuse → ATO.

## DETECTION
```bash
# Parameter-based
curl -s -I "https://target.com/redirect?url=https://evil.com"
curl -s -I "https://target.com/redirect?next=https://evil.com"
curl -s -I "https://target.com/redirect?to=https://evil.com"
curl -s -I "https://target.com/redirect?dest=https://evil.com"
curl -s -I "https://target.com/redirect?return=https://evil.com"
# Path-based
curl -s -I "https://target.com/redirect/https://evil.com"
curl -s -I "https://target.com//evil.com"
# Host header
curl -s -I -H "Host: evil.com" "https://target.com/"
# JavaScript-based
curl -s "https://target.com/redirect?url=https://evil.com" | grep -i "location\|redirect\|window.open"
```

## BYPASS TECHNIQUES
```
Subdomain: https://evil.target.com → target.com subdomain
URL parsing: https://target.com@evil.com
Fragment: https://evil.com#@target.com
Double encoding: https://%65vil.com
Backslash: https://evil.com\@target.com
Unicode: https://evil.com％00.target.com
Open redirect chain: target.com/redirect?url=target.com/redirect?url=evil.com
```

## SEVERITY AND COMPOUND RISK
An open redirect is only serious when the *origin matters* — a trusted brand
or auth domain. Judge it that way:

```
example.com/redirect → evil.com        → Low on its own
login.example.com/redirect → evil.com  → Medium (phishing surface)
OAuth redirect_uri accepts it          → High — and it needs its own test
```

Prove the redirect with a single request and stop. Do **not** build an OAuth
`redirect_uri` abuse chain, register an attacker app, or attempt to capture a
real token to justify a higher severity — that is account-takeover testing,
not redirect testing, and it is a separate scope decision. Note the OAuth
angle as a compound-risk line for the owner to chase.

Rejected at Gate 6: redirects that land on a warning interstitial, are
limited to a same-site allowlist, or require an authenticated flow the program
excludes. Those are the control working.

## DISCOVERY — FIND EVERY REDIRECTOR BEFORE TESTING ANY

Redirect bugs are missed at the map stage, not the test stage: the
hunt tests the two redirect parameters it noticed and never learns
the other nine exist. Build the inventory from evidence:

1. **Mine the crawl.** Every 3xx in the recon/crawl output is a
   redirector — list them all, with the `Location` each returned.
   A redirector whose `Location` is fixed is a note; one whose
   `Location` varies with *any* request input (parameter, path
   segment, header, cookie) is a test target.
2. **Probe the parameter names per flow.** For each flow in the
   inventory below, try the full name set (`next`, `return`,
   `returnUrl`, `redirect`, `redirect_uri`, `continue`, `dest`,
   `url`, `target`, `callback`, `goto`, `r`, `u`) even when the
   visible flow uses none — frameworks honour names the UI never
   shows, especially on login/logout and error pages.
3. **Grep the shipped JS.** Client routers and SPA guards read
   redirect targets from the query string in code the server never
   sees: search the bundles for `location.assign`, `location.replace`,
   `window.location =`, `router.push` fed by `URLSearchParams`, and
   meta-refresh templates. Each hit is a JS-sink redirector for the
   taxonomy below.
4. **Check the quiet flows.** Logout (post-logout landing), locale/
   language switchers (`?lang=` with a return path), download and
   export wrappers, click trackers and link shorteners on the brand
   domain, email-verification and unsubscribe links, and the OAuth
   *error* path (errors often redirect more loosely than successes).
5. **Archived and documented URLs.** Wayback/Gau output and the
   app's own docs/sitemap frequently name redirect endpoints that
   no current page links to; an unlinked redirector is still a
   redirector, and usually the least hardened one.

Every redirector found enters the map as tested or ruled out with
a reason — "no redirect parameters found" is a claim the five
steps above either earn or expose.

## PARAMETER INVENTORY

Redirect targets hide under many names: `next`, `return`, `returnUrl`,
`redirect`, `redirect_uri`, `continue`, `dest`, `url`, `target`,
`callback`, `goto`, `r`, `u`. Inventory them per flow, not per site —
login, logout, OAuth authorize, password reset, email verification,
payment return, SSO/SAML RelayState, deep-link handlers in mobile apps,
and any `Location` that echoes input. The OAuth `redirect_uri` is the
highest-value instance: a loose match there is not a redirect bug, it is
authorization-code theft.

## ALLOWLIST BYPASS LADDER

Work the ladder one rung at a time and record which rung the validator
falls on — that tells you the validation model:

1. Scheme-relative: `//evil.example` — passes "starts with /" checks.
2. Backslash: `/\evil.example`, `\/evil.example` — browsers normalise,
   string validators do not.
3. Userinfo: `https://target.com@evil.example` — passes "contains the
   trusted host" checks.
4. Suffix/prefix confusion: `https://target.com.evil.example`,
   `https://evil-target.com` — passes unanchored contains/suffix checks.
5. Encoding: `%2f%2fevil.example`, double-encoded, unicode slashes
   (U+FF3C, U+2215), embedded tabs/newlines (`%09`, `%0d`) that URL
   parsers strip and validators keep.
6. Parameter pollution: trusted value first, attacker value second (and
   the reverse) — frameworks disagree about which wins.
7. Open redirect on a *trusted sibling*: any allowlisted subdomain with
   its own redirect bug extends the allowlist to your host.
8. Path-relative confusion: `////evil.example`, `/..;/evil` style
   servlet path-params, and redirects built from `Host`/`X-Forwarded-Host`
   headers rather than parameters.

## PROVING IMPACT (A BARE REDIRECT IS NOT A REPORT)

Most programs pay nothing for "redirects to any site". Impact routes:

- **OAuth/SAML flow**: code or token delivered to your host = account
  takeover. Prove with your own account's code landing on a server you
  control; show the code, stop there — do not exchange another user's.
- **Trusted-domain phishing**: the link starts on the real domain; state
  it as an enabler, pair it with the login flow it wraps.
- **Redirect into a dangerous sink**: target parameter that also feeds a
  download, an update check, or a webhook — the redirect is the delivery,
  the sink is the impact.
- **Login CSRF / session fixation chains**: post-login redirect that
  carries the session to an attacker page running credentialed fetches.

If none of these exist, record the endpoint in the surface notes and
move on — an informational redirect burns triage goodwill you will need
for real findings.

## FALSE-POSITIVE TRAPS

- The redirect fires only *after* an interstitial warning page — by
  design, not reportable.
- Meta-refresh/JS redirects on error pages that never carry codes,
  tokens, or authenticated state.
- The validator rejects your host but the browser refuses it too
  (non-HTTP schemes filtered downstream) — confirm in a real browser,
  not just curl.

## REPORTING CHECKLIST

- [ ] Exact flow and parameter, with the allowlist behaviour mapped (ladder rung)
- [ ] Browser-confirmed landing on attacker host (screenshot/har)
- [ ] For OAuth/SAML: your own code/token observed on your server, unexchanged
- [ ] Impact route named (ATO / phishing enabler / sink delivery) — no bare-redirect claims
- [ ] Sibling-subdomain redirects inventoried (allowlist is only as strong as its weakest host)
- [ ] Negatives recorded for the parameters that validated correctly

---

## METHOD — MAP THE VALIDATOR BEFORE YOU BYPASS IT

Do not spray payloads. For each redirect parameter, run the differential:

1. **Baseline:** a same-site value (`/dashboard`) and an obviously
   external value (`https://example.com`). Record: status code,
   `Location` (or meta/JS target), and whether the value is reflected
   verbatim, normalized, or rejected.
2. **Fixture hosts:** use a domain you control for landing proof, and
   your own second account for any flow that carries codes or tokens.
   A redirect "to evil.com" is a claim; a request hitting your server
   log is evidence.
3. **One variable per rung:** climb the bypass ladder one transformation
   at a time. The rung that passes identifies the validator's model
   (prefix check, contains check, parser mismatch, no check) — that
   model, not the payload, is what the report should name.
4. **Confirm in a browser:** curl shows the header; the browser shows
   what a victim actually experiences, including meta-refresh and JS
   redirects curl never follows and scheme handlers curl ignores.

## TAXONOMY — FIVE REDIRECT SINKS, FIVE VALIDATORS

| Sink | Where it hides | Validator usually is |
| --- | --- | --- |
| Server 3xx `Location` | login/logout/return flows, shorteners, click trackers | Backend string check — ladder applies directly |
| Meta refresh / JS `location` | error pages, interstitials, SPA route guards reading `?next=` | Frontend check or none; the value often comes straight from the query string |
| Form `action` / POST redirect | payment returns, SSO POST bindings | The receiving flow's allowlist, checked (if at all) on the GET leg only |
| Deep link / universal link | mobile `app://`, intent filters, AASA/assetlinks targets | OS-level domain association; a web redirect *into* a claimed universal link inherits the app's trust |
| Server-side forward | "redirect" that is actually an internal forward/proxy fetch | Not a browser redirect at all — reclassify as SSRF and hunt it there |

Misclassification wastes reports: a forward is SSRF, a JS redirect on a
page with no authenticated state is usually informational, and a 3xx on
the OAuth authorize endpoint is potential code theft. Name the sink
first, then hunt.

## PARSER DIFFERENTIALS — VALIDATOR PARSER vs BROWSER PARSER

Most allowlist bypasses are two parsers disagreeing about one string.
The server validates with a string/regex/URL library; the browser
navigates with the WHATWG URL parser. Feed strings they parse
differently:

```
https://target.com%09@evil.example     tab inside authority: stripped by browsers, opaque to naive parsers
https://target.com%2f@evil.example     encoded slash before @: userinfo boundary moves
https:/\/evil.example                  mixed slashes: WHATWG normalizes, string checks see no "//"
https://evil.example%252525...         multi-encoded: validator decodes once, a downstream layer decodes again
https://target.com%00.evil.example     null byte: truncates in some stacks, host confusion in others
https://evil.example%23@target.com     fragment marker inside userinfo — order of parsing decides the host
```

For each candidate, record *both* parses: what host the validator
evidently believed (it let the request through) and what host the
browser actually navigated to (your server log). A bypass you cannot
explain as a parser differential is probably a rung of the ladder
above — identify which before reporting.

## WORKED EXAMPLES

Scheme-relative against a "must start with /" check:
```http
GET /login?next=//attacker.example/land HTTP/1.1
Host: target.com

HTTP/1.1 302 Found
Location: //attacker.example/land
```
Browser resolves the scheme-relative value cross-origin. Validator
model: prefix check on the raw string.

Userinfo against a "must contain the trusted host" check:
```http
GET /redirect?url=https://target.com@attacker.example/ HTTP/1.1

HTTP/1.1 302 Found
Location: https://target.com@attacker.example/
```
The real host is `attacker.example`; `target.com` is the userinfo.
Validator model: unanchored substring match. Confirm the landing in
your server log — some corporate proxies and browsers warn on userinfo
URLs, and a landing that never happens is not proof.

POST-leg gap: the payment-return flow validates `return_url` on the
GET status page but the POST completion handler redirects to the raw
submitted value. Same parameter, two code paths — always test both
legs of any flow that has a form POST and a later GET.

## FLOW DEPTH — WHERE THE PARAMETER EARNS ITS SEVERITY

- **OAuth `redirect_uri` matching:** test the match rule, not just the
  parameter: exact string, prefix, subdomain wildcard, path wildcard,
  and "any URI registered to any client" are five different failures.
  A prefix match on `https://app.target.com/cb` that also accepts
  `https://app.target.com/cb@attacker.example` or
  `https://app.target.com.evil.example` is code theft, full stop.
  Prove with your own authorization code delivered to your own server;
  never exchange it (per the compound-risk rule above).
- **SAML RelayState / SSO return:** RelayState is an unauthenticated
  redirect target riding a *trusted* POST. A loose RelayState on the
  IdP or SP turns the SSO completion into an open redirect on the
  most trusted domain the program owns.
- **Password-reset and email-verification returns:** the redirect
  fires in the victim's authenticated, post-reset session — phishing
  value is maximal and any token in the URL fragments/queries rides
  along. Check whether the reset token survives into the redirected
  URL's Referer to your host.
- **Redirect chains and caching:** a redirector that 301s (permanent,
  cacheable) is worse than a 302 — browsers cache it and the poisoned
  target persists. Chain two in-scope redirectors to escape an
  allowlist that permits the first hop's domain.
- **Login CSRF via post-login redirect:** a `next` that is honored
  *before* authentication completes can carry the freshly minted
  session context onto the attacker page — test the pre-auth and
  post-auth handling separately; they are often different code.

## FALSE-POSITIVE TRAPS — ADDITIONS

- The parameter is reflected but the navigation is forced same-origin
  by a frontend router that strips the host — verify the *final*
  landing host in a real browser, not the reflected string.
- Scheme payloads (`javascript:`, `data:`) that only "work" when pasted
  into the address bar — self-XSS territory, not an open redirect.
- Redirects on a dedicated, untrusted click-tracking domain that never
  carries authentication state or codes — by design; the brand domain
  is the finding, the tracker usually is not.
- Your landing page received the hit from a security scanner or the
  program's own monitoring, not from your test request — correlate
  timestamps and user agents before claiming the landing.

## REPORTING CHECKLIST — ADDITIONS

- [ ] Sink classified (3xx / JS / POST leg / deep link) and validator model named
- [ ] Parser differential, if any, explained: validator's parse vs browser's parse
- [ ] Both legs tested for POST-then-GET flows; pre-auth and post-auth handling compared
- [ ] For OAuth: the redirect_uri *match rule* stated, own code observed on own server, unexchanged
- [ ] 301 vs 302 noted (cacheability changes persistence of the flaw)
- [ ] Sibling redirectors chained or cleared — allowlist strength judged by its weakest host
