---
name: hunt-information-disclosure
description: Information disclosure — verbose errors, stack traces, debug endpoints and profilers, backup/source/metadata files, server banners, directory indexes, exposed docs. Must show the disclosed content itself and why it is not public by design.
---

# INFORMATION DISCLOSURE HUNTING

**Core:** The application tells strangers things it only means to
tell itself: internals in errors, debug surfaces left on, files that
were never meant to be served. The class proves by *showing the
content* and establishing it is not public by design — a banner or a
version string alone is a fingerprint, not a finding.

## DETECT — the disclosure surface

**Errors.** Force each error family once per input class and read
the whole body:
```
Malformed JSON / wrong types / missing fields → framework errors,
  validation internals, ORM messages naming tables and columns
Nonexistent IDs in each format (numeric, UUID, slug) → stack traces,
  SQL fragments, file paths, framework + library versions
Oversized / deeply nested payloads → parser internals
Wrong method on a real route → route tables, allowed-handler lists
```
**Debug surfaces.** Probe, do not assume:
```
/debug, /debug/default, /__debug__, /profiler, /actuator/*,
/metrics, /health (full vs liveness variants), /env, /info,
/.trace, /.well-known/* beyond the standard files, /api-docs,
/openapi.json on internal services, source maps (.js.map),
/server-status, /phpinfo.php, framework error pages in production
mode (Whoops, Django DEBUG, Rails exception pages, ASP.NET yellow
screen)
```
**Files that leak.** 
```
/robots.txt + /sitemap.xml (paths the owner forgot are sensitive),
backup copies (file.bak, file~, file.old, .save, swapped names),
config files served statically, log files under the web root,
export/dump endpoints, .DS_Store, directory indexes (autoindex on)
```
VCS and metadata exposure has its own deep treatment in
`supply-chain` (.git/.env/CI state) — route there when the probe
hits; this skill covers the application-layer disclosures.

**Banners.** Server/X-Powered-By/framework headers are inventory for
other hunts. They escalate to a finding only when they disclose
something actionable beyond versioning (internal hostnames, upstream
addresses, debug flags).

## INTERPRET

```
Content identical to the public docs/site → public by design; not a
  finding, record tested-not-vulnerable
Stack trace with no paths/secrets/queries → low at best; the proof
  bar is the *sensitive content*, not the trace's existence
Error differs between existing/nonexistent objects → an enumeration
  oracle; file under its own class, this skill's row stays honest
Debug endpoint requires auth → test the auth (hunt-auth-bypass);
  unauthenticated is the finding, authenticated is a note
```

## ESCALATE

1. From a stack trace: extract framework + version, absolute paths,
   and any SQL/table names → feed `hunt-sqli` and version-specific
   checks; the trace is the map, not the destination.
2. From a profiler/debug panel: tokens and request histories inside
   it are other people's data → the finding becomes the data's class
   (pairs with `hunt-sensitive-data-exposure`).
3. From source maps / served source: read for secrets and internal
   endpoints → `hunt-apikey-leak`, `recon-deep`.
4. From an enumeration oracle: demonstrate it at small scale (two
   known IDs) — do not bulk-enumerate a production user base.

## PROVE

The record contains the **disclosed content itself** (excerpted,
secrets redacted in the report but their presence and type named),
the unauthenticated/low-actor request that retrieved it, and the
reason it is not public by design (not linked, not in docs, contains
internals). Negative control: a sibling path of the same kind that
correctly 404s/401s, recorded alongside — a server that discloses
*everything* is a different (misconfiguration) claim and is filed
under `hunt-misconfiguration` with this content as its evidence.

## BUDGET

Per surface: one probe per error family per input class (≤ ~10
requests), one pass over the debug-surface list (≤ ~20 paths), one
pass over the leak-file list (≤ ~20 paths). A path that 404s is
done — no spelling variants beyond the listed encodings. Stop the
whole class pass when one disclosure is proven and its escalation
step is recorded; breadth beyond that is the coverage ledger's job,
one row per surface.
