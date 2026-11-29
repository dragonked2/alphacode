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
