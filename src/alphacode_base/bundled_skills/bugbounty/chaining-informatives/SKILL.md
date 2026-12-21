---
name: chaining-informatives
description: Chaining and informatives log discipline — banking minor bugs and weird behaviour as chain fuel, canonical chain recipes (open redirect to OAuth token theft, XSS to account takeover, info leak to IDOR, SSRF to cloud metadata, CSRF email change to reset takeover), report-now versus bank-for-chain decision, escalation before reporting. Companion to chain-reasoning evidence graphs.
---

# CHAINING & INFORMATIVES — MINOR BUGS ARE PARTS, NOT PRODUCTS

chain-reasoning governs how a chain is represented and proven. This
skill governs the inventory that makes chains possible: the
informatives log, and the decision of when a minor bug is reported
versus banked. A minor bug reported unchained is a dismissal cause;
the same bug as a chain link is a critical story.

## THE INFORMATIVES LOG

One running log per program, appended during the hunt, never
reconstructed after. Every entry:

```
what        the primitive, precisely (endpoint, parameter, behaviour)
proof       request/response or observation that establishes it
limits      what it does NOT do (self-only, needs interaction,
            same-origin only, read-only, one record…)
needs       what would make it bite (a victim context, a token,
            an internal target, an ID source, a second bug)
date/state  when seen; open / chained-into <finding> / dead (why)
```

Log weird behaviour too, not just bugs: inconsistent errors,
fields the UI hides, endpoints that answer oddly, timing deltas,
features half-deployed. Chains are usually spotted in notes, not
live. Review the log whenever a new primitive lands: ask of every
open entry "does the new thing satisfy your *needs*?" and of the
new primitive "whose needs do you satisfy?"

## CANONICAL RECIPES — PATTERN-MATCH, THEN PROVE

```
open redirect on allowlisted host  → OAuth code/token theft
  (redirect_uri validation passes, code lands on attacker server)
stored/reflected XSS               → session riding / CSRF-token read
  → email/password change → account takeover (HttpOnly stops cookie
  theft, not riding)
CSRF on email change               → password reset to attacker
  mailbox → takeover (no re-auth is the enabler)
info leak (IDs, paths, versions)   → IDOR with harvested IDs /
  targeted CVE / SSRF internal map; source leak → offline bug-finding
SSRF                               → internal admin service /
  cloud metadata → credentials → cloud (validate minimally, stop)
subdomain takeover / dangling DNS  → cookie scope abuse, OAuth
  redirect host, trusted-origin phishing/XSS
upload (SVG/HTML)                  → stored XSS in staff surface
  → staff session actions
enumeration oracle + weak lockout  → targeted password attack
  surface (report the combination, respect program rules)
CORS reflection + credentials      → cross-origin read of
  authenticated data (prove the read, not the header)
clickjacking frame + single-click  → state change by redress
  action (prove action fires framed, cookies sent)
second-order marker                → admin panel / batch job /
  PDF generator execution context
```

A recipe is a hypothesis, not a claim: each edge is demonstrated
with its own proof before the chain is reported as one story, end
to end, on test accounts. Partial chains are reported at the
severity actually proven, with the unproven edge named as such.

## REPORT NOW vs BANK

Report now when: the bug stands alone at meaningful severity;
the program rewards the class as-is; the primitive is likely to
be found/duplicated soon; or no plausible chain partner exists
in the current surface.

Bank when: standalone severity is informational/low; a named
*needs* entry has a realistic partner in scope; or reporting now
would burn the primitive (fix closes the chain path) before the
chain is attempted. Banking is a decision with a review trigger
(new surface, new primitive, program change), not indefinite
hoarding — stale informatives get re-tested or marked dead.

Escalate before reporting, always: past `alert(1)` to an action;
past reflection to execution; past callback to internal response;
past one record to demonstrated breadth (small sample). The
escalation attempt and its result belong in the log either way —
a failed escalation with a named blocker is coverage, silence
is not.

## CHAIN ACCOUNTING

A chain is filed as one finding with N proven edges, not N findings
hoping to be read together. The record names each edge's own proof
artifact, the prerequisite the previous edge supplies, and the
weakest edge — severity is argued from the end state, but
confidence is capped by the least-proven link. If an edge is only
candidate-grade, the chain is reported at the severity of the
proven prefix with the unproven edge labelled, and the missing
artifact becomes the next hunt objective rather than a rhetorical
bridge. Re-test banked primitives after target changes: a patched
link silently demotes every chain that routed through it.
