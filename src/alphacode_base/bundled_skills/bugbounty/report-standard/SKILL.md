---
name: report-standard
description: Report writing standard and program economics — eight-component triageable report, title formula, severity versus impact story, steps to reproduce from zero, report lifecycle and dismissal causes, dispute conduct, program selection scoring (scope breadth response speed payout saturation), validation pass before submission. Companion to report and finding-validation gates.
---

# REPORT STANDARD — TRIAGEABLE OR IT DIDN'T HAPPEN

finding-validation decides whether a finding may be submitted;
`report` structures the analysis. This standard governs the artifact
the triager actually reads, and the program economics around it.
Proof is the product: scanner output without demonstrated
exploitability is commonly out of scope by policy.

## THE EIGHT COMPONENTS

1. **Title** — one line: bug class + location + consequence.
   "[Class] in [endpoint] allows [actor] to [consequence] on
   [victim/scope]". Vague titles undersell real bugs and oversell
   weak ones; both cost triage trust.
2. **Summary** — endpoint, parameters, preconditions, what happens.
   Three sentences a non-specialist can follow.
3. **Severity** — honest rating, CVSS-anchored. Severity rates how
   bad the consequence is; it is not the place for narrative.
4. **Steps to reproduce** — explicit, from zero: account setup,
   exact requests in order, expected vs actual at the decisive
   step. Assume a reader who has never seen the bug and is not a
   security specialist. If a step needs your session state, say
   how to recreate it.
5. **Proof of concept** — request/response pair, script, or
   recording a stranger can replay. Minimal data, redacted,
   own test accounts; one record proves breadth — never dump.
6. **Impact / attack scenario** — separate from severity: narrate
   realistic exploitation to worst *plausible* case. Severity
   rates; impact storytells. No invented hypotheticals, no
   "could potentially" chains you did not demonstrate — chain
   first (chaining-informatives), then narrate what you proved.
7. **Mitigation** — only when root cause is genuinely understood.
   A wrong fix suggestion confuses more than silence.
8. **Validation pass** — re-run your own steps and PoC cold before
   submitting. If it doesn't reproduce from the written steps, the
   report is not ready, whatever the hunt log says.

## LIFECYCLE & DISMISSAL CAUSES

Reports move: needs-more-info → informative / duplicate /
not-applicable → triaged → resolved. Only triaged/resolved pay.
Dismissals trace to four causes, each with a pre-submission fix:

```
out of scope            → scope parsed before hunting, asset cited
class program ignores   → exclusions read; class checked against them
minor bug unchained     → chain before reporting, or bank it
impact communicated     → attack scenario written, title carries
  poorly                  the consequence
```

Disputes: fix your own real mistakes first, then re-argue validity/
severity/payout calmly with evidence. Never spam or pester;
reputation compounds — valid high-impact reports plus professional
conduct earn private-program invites, which are less crowded and
faster. One bounty is never worth a ban.

## PROGRAM SELECTION — SCORE BEFORE COMMITTING

First filter is asset type, not payload skill: interactive/social
web has the largest surface and most competition; general web less;
mobile, APIs, source, hardware raise the barrier and thin the
crowd. Fewer hunters = fewer duplicates. Match asset to skills you
actually have, or deliberately pick a higher-barrier class.

Score targets: **scope breadth × response speed × payout**, penalize
saturation (small, mature, heavily hunted scopes where everything
easy is found and duplicated). Read before committing: exact scope
and excluded classes (a legal boundary, not a suggestion), payout
table and paid-vs-VDP status, triage/response time (slow programs
waste the feedback loop). Large-scope programs and fast VDPs give
quick signal; parse scope/exclusions into a hard allowlist before
any request is sent.

## SUSTAINING OUTPUT

Slumps are normal. Rotate among a few targets; hunt one bug class
across them rather than wandering; look for weird behaviour to
chain rather than one silver bullet; keep the informatives log
(chaining-informatives) — today's dismissed minor is tomorrow's
chain link. Reuse the report template; spend novelty on the hunt,
not the formatting. Notes as you go: tested features, weird
behaviours, IDs, endpoints — chains are spotted in notes.
