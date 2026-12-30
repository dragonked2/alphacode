---
name: pack-path-traversal
description: Path traversal decision pack — prove a file parameter escaped its intended root with canary files, or close it with boundary controls.
---

# Pack: Path Traversal (decision layer)

Companion to `hunt-path-traversal`, which catalogs encodings and
bypass spellings. This pack decides whether a parameter truly escaped
its intended directory, what class of file that exposes, and where
proof must stop so a traversal finding never becomes data theft.

## 1. Scope & safety gate

- Authorized scope only. The proof target is a canary: a file you
  planted, a file the application itself serves publicly from another
  directory, or a universally known inert file whose first bytes prove
  escape. You never need another user's file, a credential file, or a
  config with secrets to prove traversal.
- If the only reachable proof is a sensitive file, read the minimum
  that proves escape (existence, size, a non-secret header line) and
  stop. Do not download, store, or quote secret material; note the
  path and that contents were not retained.
- No write traversal proof on production: demonstrating arbitrary file
  write by writing is how findings become incidents. Write capability
  is argued from the same boundary failure plus the endpoint's known
  function, or demonstrated in a lab replica.
- One request per hypothesis; traversal is deterministic, fuzzing
  volume is for lab work, not shared systems.
- Respect scope boundaries between hosts/tenants: escaping into a
  sibling tenant's directory on shared hosting is exactly the finding,
  but you prove it with your own second tenant's canary, never by
  reading a stranger's files.

## 2. Threat model & invariant

A parameter (filename, path, template name, archive entry, download
id resolved to a path) is joined to a base directory. If `..`
segments, absolute paths, separators, or encodings survive to the
filesystem layer, the resolved path leaves the base.

Invariant to test, per parameter:

> The canonicalized resolved path is always inside the intended root,
> for every encoding and spelling the stack accepts, on both read and
> write paths.

Distinguish the failure shapes; they carry different impact:

| Shape | Meaning |
|---|---|
| Relative escape | `../` segments climb above the root |
| Absolute path accepted | Parameter replaces the root entirely |
| Prefix-check bypass | Check passes on a sibling dir sharing the root's name prefix |
| Encoding differential | WAF/filter sees one path, filesystem resolves another |
| Archive extraction escape | Entry names write outside the extraction dir (zip-slip family) |
| Symlink following | Inside-root symlink points out; may be by design or planted |

Also distinguish read vs write vs include/execute: the same escape is
information disclosure, file overwrite, or code execution depending
on what the application does with the resolved path.

## 3. Surface inventory

Inventory every parameter that becomes a filesystem path:

- Download/export/report endpoints taking a filename or path.
- Template/theme/language selection, static-file handlers, media
  resizing with a source path.
- Upload handling: stored filename, extraction of archives, import of
  bundles/templates.
- Backup/restore, log viewing, attachment preview, PDF/image
  generation from a named file.
- API fields that look like ids but resolve to paths server-side
  (check error messages and timing for filesystem behavior).
- Client-supplied paths in JSON bodies, headers, and cookies — not
  only query strings.

For each: intended root (infer from legitimate values), read or write,
authentication required, whether the response returns content, an
error, or only a status (blind), and what file classes sit adjacent
to the root (app code, config, other tenants, system files) — argued
from architecture, not by listing directories you should not read.

Plant canaries where the product allows: upload a uniquely named file
to your own account/tenant, note its path shape, and use a second
account/tenant canary as the escape target when cross-tenant impact
is the question.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** Request a legitimate file; capture status,
   content type, length, and a content marker. Also request a
   nonexistent legitimate name to learn the not-found behavior — this
   pair is your oracle for everything after.
2. **Boundary probe.** Request a path that stays inside the root but
   uses traversal spelling to reach the same legitimate file
   (down-and-back-up). Success shows spelling is not normalized away;
   failure shows a filter whose exact rule you now probe.
3. **One-level escape to canary.** Climb one level toward a canary or
   known inert file. Compare against both controls: content match is
   proof; not-found behavior means either no escape or wrong depth —
   vary depth methodically, one level at a time, recording each.
4. **Absolute-path probe.** Supply an absolute path to the same
   canary. Some stacks block `..` but honor absolute paths; the two
   are separate hypotheses.
5. **Encoding variants.** Only if plain spellings fail: URL-encoding,
   double-encoding, separator variants, null-byte-era spellings on
   legacy stacks — per `hunt-path-traversal`, one family at a time,
   each judged against the controls.
6. **Blind confirmation.** If content is never returned, use
   differential behavior: existing-canary vs nonexistent path
   (status, length, timing, error text), or an out-of-band effect you
   control (file appears in your own listing, import succeeds).
   A single timing difference is a lead, not proof; repeat with
   controls interleaved.
7. **Write-path assessment.** For upload/extraction surfaces, test
   whether entry names or stored names can contain separators at all,
   using your own tenant's space and a canary name. Escape beyond
   your own space is argued, not executed, on shared systems.
8. **Second-account check.** Where tenant isolation is the claim,
   repeat the winning probe against your second account's canary.
   Cross-tenant read of your own canary is the complete proof.

Decision rule: confirmed when canary content (or a controlled blind
differential) is obtained through a path that canonicalizes outside
the intended root, with baseline and not-found controls on record.

### Edge cases that change the verdict

- **Windows separator/drive forms:** backslash and drive-relative
  paths on Windows-hosted apps; a POSIX-only negative does not
  close a mixed deployment.
- **Trailing-dot/space normalization:** Windows strips trailing dots
  and spaces, defeating extension checks; canary filename variants
  decide.
- **Case-insensitive filesystems:** case variants reaching canary
  files whose names differ by case indicate filesystem semantics
  the allowlist did not model.
- **Archive entry absolute paths:** entries with absolute names
  extracted into your tenant space test a different code path than
  parent-segment entries.
- **Template inclusion vs file read:** traversal into template
  directories may execute rather than disclose; classify by what
  the response does with your canary template, in your tenant.
- **Race with symlink swap:** upload-then-read flows where a symlink
  can be swapped between check and use are argued from flow design;
  timing races are not run against shared systems.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families differ by spelling; the target is always a canary or inert
known file.

- **Relative climb:** repeated parent segments at increasing depth to
  the canary.
- **Down-and-back:** inside-root detour proving spelling survival
  before any escape is attempted.
- **Absolute path:** full path to the canary, with and without
  leading separator variants.
- **Encoded separators/dots:** single and double URL-encoding,
  overlong or Unicode separator forms where the stack is known to
  normalize late.
- **Prefix-sibling:** path into a sibling directory sharing the
  root's prefix, testing naive `startswith` checks — target your own
  sibling canary.
- **Archive entry names:** entries whose names contain parent
  segments, extracted only into your own tenant space.
- **Trailing/extension tricks:** where a fixed extension is appended,
  spellings that neutralize it, judged by canary read-back.

Out of bounds: reading credential/config/secret files beyond minimum
escape proof, directory listing of other tenants, write probes
outside your own space, and traversal into system files as a trophy
when a canary already proved the boundary failure.

## 6. Proof packet

- Inventory entry: parameter, intended root, read/write, auth.
- Baseline and not-found controls.
- Winning request and canary content match (canary value quoted;
  sensitive content never quoted).
- Depth/spelling that worked and the variants that failed — the fix
  must be checked against all of them.
- Impact class argued precisely: which file classes are reachable
  from the escaped position, based on architecture, with what was
  actually read clearly separated from what is inferred.
- Tenant statement: whether cross-account/tenant escape was proven
  with own canaries, or remains inference.
- Cleanup: canaries planted and removed, nothing else touched.

## 7. False-positive guards

- **Error-page echo:** the parameter reflected in an error is not file
  content. Require canary bytes, not your own input coming back.
- **SPA/static fallback:** many servers return the app shell with 200
  for any path; compare body hash against baseline before claiming.
- **Intended public root:** serving files from a public directory by
  design, including `../` that canonicalizes back inside it, is not
  traversal. The invariant is about the intended root, not spelling.
- **Id-to-path mapping with allowlist:** if the parameter only ever
  selects from server-side records, traversal spellings returning
  not-found is the control working.
- **WAF block vs app behavior:** a 403 from an edge filter does not
  prove the app is safe, nor vulnerable; record which layer answered
  and whether direct-origin behavior is in scope to test.
- **Timing-only blind claims:** require interleaved controls and a
  second differential signal before reporting.

## 8. Severity & impact calibration

- **Critical:** unauthenticated read of application config/credentials
  class files, write escape reaching code or config, cross-tenant
  read/write on shared hosting.
- **High:** authenticated escape to other tenants' data or app source,
  archive extraction writing outside tenant space.
- **Medium:** escape confined to non-sensitive sibling directories,
  blind traversal with proven existence oracle but no content.
- **Low:** escape reaching only public/inert files, self-tenant only,
  or spelling accepted but canonicalization keeps it inside the root
  (hardening note).
- Calibrate on file classes reachable, not files read: you stopped at
  a canary by design, so severity argues from position. Say so.
- Authentication requirement and user interaction (victim must upload
  a crafted archive) discount; unauthenticated download parameters
  do not get discounted for obscurity.

## 9. Chaining

- **Traversal → credential disclosure → auth bypass:** argued by file
  class; do not complete the chain with real credentials.
- **Traversal (write) → code execution:** upload/extraction escape
  into a served or executed location; lab or operator-approved proof
  only.
- **Traversal → SSRF-adjacent reads:** `file://`-style handling in
  fetchers belongs to the SSRF pack; this pack claims the path
  boundary failure.
- **Symlink plant + traversal:** an upload that can plant a symlink
  plus a reader that follows it; each link proven with own canaries.
- **Traversal + info disclosure:** error messages leaking absolute
  paths turn blind traversal into aimed traversal; report the leak as
  the enabler it is.

## 10. Remediation & retest verification

Expected fixes: canonicalize and verify the resolved path is inside
the root (with separator-aware prefix check); allowlist file ids
instead of paths; reject separators/absolute paths in names; extract
archives with entry-path validation; serve downloads through a
handler that never takes a raw path.

Retest protocol:

1. Baseline legitimate file still served.
2. Winning probe and every failed variant from the packet now return
   not-found/forbidden, canary unreachable.
3. Prefix-sibling and absolute-path probes re-run specifically —
   naive fixes often close `../` and leave these.
4. Second-account canary unreachable cross-tenant.
5. Sibling parameters from the inventory spot-checked for the same
   join logic.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-escape` | Canary read outside intended root | Proof packet |
| `confirmed-blind` | Controlled differential, no content | Interleaved controls |
| `write-escape-argued` | Boundary failure + write function, not executed | Reasoning + read-side proof |
| `canonicalization-holds` | Spellings accepted, resolved path stays inside | Down-and-back + escape failures |
| `allowlist-bound` | Parameter selects server records only | Spelling probes → not-found |
| `edge-filtered-only` | WAF blocks; app behavior unknown | Layer attribution |
| `not-a-path` | Parameter never reaches filesystem | Inventory evidence |
| `untested` | Inventoried, no probes | — |

Close the class when every path parameter has a state, and every
`edge-filtered-only` entry is explicitly accepted as residual risk or
retested at the origin.
