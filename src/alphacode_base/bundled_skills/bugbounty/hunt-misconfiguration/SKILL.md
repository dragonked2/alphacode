---
name: hunt-misconfiguration
description: Security misconfiguration — missing/weak security headers with demonstrated consequence, directory listing, exposed VCS and metadata endpoints, permissive CORS defaults, default error pages, unnecessary services and methods. A configuration observation becomes a finding only with its consequence demonstrated or inherent in the exposed content.
---

# SECURITY MISCONFIGURATION HUNTING

**Core:** The platform's own settings create the exposure: features
left on, defaults left open, listings left enabled. The discipline
of this class is the consequence: a missing header is a hardening
note; a missing header *plus the attack it enables* is a finding.
Never file the scanner's checklist — file what each setting lets an
attacker do, or the sensitive content the setting exposes.

## DETECT — the configuration surface

**Headers (baseline every target).**
```
Content-Security-Policy: absent / unsafe-inline / wildcard sources
  → consequence shown via hunt-xss or a framing PoC
X-Frame-Options / frame-ancestors: absent → clickjacking PoC with a
  state-changing framed action (a login form alone is weak)
Strict-Transport-Security: absent on an HTTPS app with an HTTP
  listener that serves or redirects with content
X-Content-Type-Options: absent + user uploads → MIME-sniffing demo
Referrer-Policy / Permissions-Policy: note-only unless data flows
Server / X-Powered-By detail → inventory (hunt-information-disclosure)
```
**CORS defaults.** Wildcard or reflected Origin **with credentials**
is the finding; wildcard without credentials on public data is not.
Full method in `hunt-cors` — this skill routes there and records the
configuration row.
**Listings and metadata.**
```
Directory listing (autoindex) on upload/static/backup directories —
  the listing is the exposure; one sensitive file inside escalates
.git/.svn/.hg, .env, config files → supply-chain skill (deep
  treatment); record the configuration row here, escalate there
Cloud metadata reachable from the app tier → hunt-ssrf's proof bar
  applies (internal body), configuration is the root cause
```
**Platform defaults.**
```
Default error pages revealing framework + version (inventory),
  TRACE/OPTIONS enabled with reflection (rarely a finding alone),
  unnecessary services on the host (admin panels on high ports,
  databases reachable), sample/demo apps and installers left in
  place (setup wizards are unauthenticated admin — that IS a finding),
  TLS: expired/wrong-host certs and obsolete protocols — report
  only with the program's stated bar; most programs exclude pure
  TLS-scanner output
```

## INTERPRET

```
Setting absent, no demonstrable consequence → hardening note in
  the coverage ledger, NOT a finding
Setting exposes content → the finding is the content's class;
  misconfiguration is the root cause named in the report
Scanner said so → verify by hand; automated header/TLS findings
  are the most common false-positive class in triage
The program's policy excludes it (many exclude header findings) →
  record and move on; policy beats the checklist
```

## ESCALATE

1. Listing → sensitive file → that file's class (credentials →
   `credential-attack` validation, source → `supply-chain`).
2. Missing framing protection → build the clickjacking PoC against
   a real state-changing action, or downgrade to a note.
3. Permissive CORS → demonstrate reading an authenticated response
   cross-origin (hunt-cors proof), not just the header echo.
4. Setup wizard / default admin → `credential-attack` for defaults,
   then stop: an untouched installer is proven by its reachability
   plus one harmless read, not by completing the install.

## PROVE

Each configuration finding carries: the observed configuration (the
actual headers/response/config content), the **demonstrated
consequence** or the **exposed content**, and the negative control
(a sibling host/path with the setting correct, or the same request
without the enabling condition). Findings-lifecycle §9 applies: no
consequence and no exposed content ⇒ OBSERVATION, however many
scanners agree.

## BUDGET

One baseline pass per host: headers (1 request), CORS matrix
(≤ 6 origin/method combinations), listing/metadata paths
(≤ ~25 paths), default pages (≤ 5). Consequence demonstrations are
budgeted by the class they escalate into, not here. A host's
configuration row is complete when the baseline pass and any
triggered consequence demo are recorded — re-running scanner lists
against the same host is not coverage.
