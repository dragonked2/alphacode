---
name: pack-upload
description: Decision layer for file-upload flaws — validator/processor/server agreement, sink classification, canary proof and served-content severity.
---

# PACK: FILE UPLOAD (DECISION LAYER)

This pack decides *what an accepted file actually proves*. `hunt-upload`
and `upload-bypass-matrix` hold the bypass catalogue; this pack is the
adjudication layer between "the server took my file" and a finding.
Acceptance is not impact. Impact lives in who can retrieve the file,
as what content type, from which origin, after which processing.

Three systems must agree on what the file is: the validator, the
processor (image pipeline, AV scanner, archive extractor, document
converter), and the server that stores and serves it. Every decision
below maps a disagreement to a sink, and a sink to a severity.

## 1. Scope & safety gate

- Upload only to accounts you own, into surfaces where you can delete
  the file afterwards. Record the deletion path before uploading.
- Canary content only: unique marker strings, inert images, harmless
  archives. No executable payloads, no shells, no malware samples,
  no files designed to execute on the server or in another user's
  browser beyond a self-viewed marker on your own account where the
  program explicitly permits stored-XSS proof.
- Respect size/count limits in the program rules; storage abuse and
  scan-queue flooding are out of bounds even when technically easy.
- Archives: few entries, small uncompressed size, paths that stay
  inside a canary directory you can verify and clean. Never aim an
  extraction path at application code or configuration locations.
- If uploads are moderated or AV-scanned, do not try to defeat the
  scanner with obfuscated active content; the scan window is tested
  with timing and inert markers (§4), not with real threats.
- Third-party storage (presigned URLs, direct-to-bucket): confirm
  the bucket/domain is in program scope before probing its ACLs.
- Gate record: surface, account, deletion path, canary marker,
  program constraints on file types and stored-XSS proof.

## 2. Threat model & invariant

The invariant: **a file is stored, processed, and served only as the
type and audience the feature intends.** Break it into four checkable
sub-invariants and test the one your surface actually promises:

| Sub-invariant | Statement | Failure sink |
|---|---|---|
| Type integrity | Served Content-Type/extension matches allowed types | Stored XSS, content sniffing |
| Audience integrity | Only intended viewers can retrieve the file | Private file disclosure |
| Processing safety | Parsers/converters treat content as data | Parser XXE/SSRF, converter flaws |
| Path integrity | Stored name/location is server-chosen, inert | Overwrite, traversal, execution |

Classify the feature before probing, because it sets expectations:

- **Avatar/profile image** — public by design, re-encoded usually;
  audience flaws are unlikely, type/processing flaws are the game.
- **Document attachment** (invoice, ID, contract) — private by
  design; audience and presigned-URL lifetime dominate.
- **Import** (CSV, archive, backup restore) — processing is the
  feature; parser and extraction sinks dominate.
- **Media gallery / UGC** — public, served to others; stored-content
  sinks dominate.
- **Support/ticket attachment** — audience is staff; a file rendered
  in an admin browser is a higher-value sink than self-view.

Threat model: a low-privilege user uploads a file whose *interpreted*
type or audience differs from its *validated* type or audience,
reaching a victim browser, a parser, or a storage location with more
privilege than the uploader.

Name the sink before the probe. "Extension bypass" is not a sink;
"served as text/html from the app origin to other users" is.

## 3. Surface inventory (where it hides, signals)

For each upload surface record: accepted types (stated vs enforced),
size limit, processing steps, storage location, retrieval URL shape,
audience, deletion behaviour.

Where surfaces hide beyond the obvious file picker:

- Avatar, cover photo, and profile-banner fields (often weaker
  validation than the main upload path).
- Import/restore wizards: CSV, XML, JSON, zip/tar archives, database
  or workspace backups, theme/plugin packages.
- Document conversion: PDF generation from uploaded HTML/office
  files, thumbnail/preview pipelines, OCR and transcription queues.
- Email-in and webhook-in attachments ingested without a UI.
- Rich-text editors with image/file embedding; markdown attachments.
- Mobile API upload endpoints that skip web validation (test the
  API path the app actually uses, not only the browser form).
- Presigned-URL flows: the API signs, the client PUTs directly to
  storage — validation may exist only in the signing step, or nowhere.
- URL-fetch import ("upload from URL"): the server fetches; that is
  an SSRF-shaped surface wearing an upload costume — hand the fetch
  link to the SSRF pack and keep the stored-file link here.

Signals: validation error messages naming the check (extension list,
MIME list, magic bytes); file served from app origin vs CDN vs
separate user-content domain; original filename preserved in URL;
Content-Disposition absent; processing delay before the file appears
(scan/convert queue = window); predictable storage keys (sequential
IDs, username-based paths).

## 4. Detection workflow (ordered experiments, controls)

1. **Legitimate baseline.** Upload a valid file of each allowed type.
   Record: stored URL, served Content-Type, Content-Disposition,
   cache headers, audience (fetch logged-out and as account B),
   processing transformations (resized? re-encoded? metadata kept?).
2. **Type-agreement matrix.** Vary one attribute at a time —
   extension, declared Content-Type, magic bytes, filename shape —
   with inert canary content. Record accept/reject *and* the served
   type for anything accepted. The matrix, not any single cell, is
   the evidence.
3. **Retrieval test.** For every accepted canary, fetch it as:
   owner, other account, unauthenticated. Note origin, headers,
   and whether the browser would render or download it.
4. **Processing test.** Determine what the processor did: compare
   bytes in vs bytes out, check metadata survival, preview/thumbnail
   generation, text extraction. A re-encode that strips your marker
   is a control working — record it as such.
5. **Scan-window test.** If scanning/moderation exists, measure the
   interval between upload-complete and scan verdict, and whether
   the file is retrievable (by whom) during that window. Inert
   marker only; the finding is the window and audience, not content.
6. **Archive test.** Upload a small archive with canary entries:
   nested archive, entry with path separators, entry with absolute-
   looking name, symlink entry — all pointing at canary names.
   Verify where entries land and whether they become retrievable.
7. **Presigned-URL test.** Where direct-to-storage is used, check
   what the signature binds: key, content type, size, expiry,
   single-use. Reuse and cross-account use of *your own* URLs only.
8. **Negative controls.** A plainly disallowed type must reject; a
   private file fetched logged-out must deny. If controls fail,
   your baseline understanding is wrong — stop and remodel.
9. **Cleanup.** Delete every canary, verify deletion actually removes
   retrieval (CDN cache may outlive origin deletion — note TTL).

Decision point: if everything accepted is re-encoded and served as
an inert type from a separate origin with correct audience, the
surface is well-built; close it as negative with the matrix as
evidence instead of escalating probe exoticness.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

All probes carry a unique marker string and are inert by design.

- **Extension/declared-type differentials:** allowed extension with
  mismatched declared type, double extensions, case variants,
  trailing dot/space shapes — content remains a text canary.
- **Magic-byte differentials:** valid image header + canary tail;
  canary text with image extension. Question: which layer decides?
- **SVG canary:** well-formed SVG with a text marker and no script,
  testing whether SVG is accepted, sanitised, re-encoded, and as
  what type it is served. Script-bearing SVG only on your own
  account view and only if the program permits stored-XSS proof.
- **HTML canary:** inert HTML file with marker text (no script) to
  test served type and rendering vs download behaviour.
- **Archive canaries:** zip/tar with marker entries, nested archive,
  path-separator entry names, symlink entry to a canary target.
- **Filename channel probes:** very long names, unicode/RTL shapes,
  names with path separators, names colliding with an existing
  canary of yours — watching stored-name generation, not overwriting
  anything real.
- **Metadata canaries:** image with marker in EXIF/comment fields;
  office/PDF with marker metadata — does processing strip, keep,
  or render it?
- **Parser canaries:** XML-based formats (SVG, DOCX, XLSX, ODT)
  containing a defined internal entity marker — DTD processing
  proof belongs to `pack-xxe`; here you establish reachability.
- **Size/count boundary probes:** at-limit and just-over-limit
  files, zero-byte file, truncated valid file — error handling and
  partial-storage behaviour, within program limits.

Never: executable server-side code, web shells, scanner-evasion
obfuscation, decompression bombs, or content aimed at other users.

## 6. Proof packet (exact artifacts required to claim)

- Feature classification (§2) and the sub-invariant allegedly broken.
- Baseline record: valid upload, served headers, audience results.
- The type-agreement matrix cells relevant to the claim, with
  accept/reject and served Content-Type per cell.
- Retrieval evidence: URL, response headers, and body marker fetched
  as the claimed audience (other account / unauthenticated / staff
  view simulation), with cookies/session state made explicit.
- Processing evidence: bytes-in vs bytes-out comparison, or scan-
  window timing measurements with timestamps.
- For audience flaws: proof the file was marked private by the
  feature and retrievable without the owner's authorisation.
- For path flaws: where the canary landed, shown by retrieval or
  listing, and that the location was server-unintended.
- Cleanup record: canaries deleted, cache expiry noted, anything
  left behind named for the program.
- Impact line: who views/retrieves, from which origin, with what
  browser/parser interpretation — the sink stated plainly.

Accepted-but-inert (stored, never served as active type, correct
audience) does not meet the packet bar. Ledger as `signal` at most.

## 7. False-positive guards

- **Extension accepted, execution absent.** A `.php`-named text file
  served as octet-stream download from a CDN is not RCE and usually
  not a finding at all. Claim the sink you proved.
- **Self-XSS only.** Marker renders only in the uploader's own
  session with no path to another viewer: informational at best
  unless staff/other-user viewing is demonstrated.
- **Separate user-content origin.** Correctly isolated origins with
  download disposition neutralise most stored-content claims; check
  cookie scope before arguing session impact.
- **Re-encode neutralisation.** If the pipeline re-encodes images
  and strips metadata, polyglot and metadata claims die — verify
  bytes-out instead of assuming survival.
- **Scanner rejection is not a bypass.** File accepted into
  quarantine but never retrievable is the control working.
- **Public-by-design files.** Avatar/gallery audience "flaws" need
  the feature to promise privacy; check product copy first.
- **Presigned URL possession.** A long, unguessable, expiring URL
  is a capability by design; the flaw is excessive lifetime,
  missing binding, or guessable keys — name which.
- **Content sniffing mitigations.** `X-Content-Type-Options: nosniff`
  plus correct served type closes sniffing claims in modern
  browsers; test rendering, don't theorise it.

## 8. Severity & impact calibration

Severity follows sink × audience × origin trust:

- **Stored XSS on app origin, other users/staff viewing:** high;
  admin-viewed attachments push toward critical only with a
  demonstrated privileged action path, not by assertion.
- **Private file disclosure:** scales with file sensitivity the
  feature holds (ID documents, contracts) and guessability of keys;
  sequential keys + no auth is the severe end.
- **Parser reachability (XXE/SSRF-shaped):** severity is set by the
  chained pack's proof; upload alone proves delivery, not impact.
- **Path integrity:** overwrite of own files is low; writing into a
  served or executed location is high — but execution must be
  demonstrated with an inert marker response, never assumed from
  the path name.
- **Scan-window exposure:** scales with window length and audience
  during the window; seconds + owner-only is low, minutes + public
  URL is materially worse.
- **Type confusion without active sink:** low/informational;
  report as hardening only if the program pays for it.

Discounts: authentication required, victim interaction needed,
isolated origin, short presigned expiry, effective re-encode.
Never price in server code execution that was not demonstrated.

## 9. Chaining

- Upload → stored XSS: sink proof here, script-context proof under
  the XSS rules of the program; one finding, two links.
- Upload → XXE/SSRF via document parsers: this pack proves the file
  reaches the parser; `pack-xxe` / SSRF pack proves the effect.
- Upload → audience flaw + predictable keys: enumeration impact
  needs key-space arithmetic, not adjectives.
- Upload → archive extraction + path traversal: canary landing
  location is the joint proof; traversal pack judges the path rule.
- Upload → presigned-URL abuse + storage ACL: cross-account write
  to your own second account's prefix is the bounded demonstration.
- Chain rule: delivery is not impact. Each downstream link needs
  its own proof packet; severity caps at the weakest proven link.

## 10. Remediation & retest verification

Fixes that close upload flaws:

1. Allowlist by content inspection (magic bytes + parser validation),
   not extension or declared type alone; reject on disagreement.
2. Re-encode images, sanitise SVG, strip metadata; serve processed
   output, never the original bytes, for renderable types.
3. Random server-generated storage keys; original filename kept as
   display metadata only, encoded on output.
4. Separate user-content origin, `Content-Disposition: attachment`
   for non-renderable types, `nosniff`, restrictive CSP on served
   files.
5. Private by default: authorisation check on every retrieval,
   short-lived presigned URLs bound to key/type/size.
6. Scan before availability, or quarantine audience = owner-only
   until verdict; extraction in a sandbox with path canonicalisation
   and entry/size caps.

Retest: rerun the baseline, the exact matrix cells that failed,
retrieval as each audience, and one neighbouring cell (fix often
covers the reported extension, not its cousin). Pass = canary
rejected or served inert with correct audience, legitimate uploads
still work, and previously uploaded canaries are gone or inert.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Surface + feature class recorded | Baseline run |
| `baseline-clean` | Valid upload served/audienced as intended | Matrix run |
| `matrix-negative` | Differentials rejected or served inert | Closed or deeper sink test |
| `signal` | Accepted canary, sink unproven | Retrieval/processing proof |
| `confirmed` | Full proof packet (§6) complete | Report filed |
| `blocked-scope` | Storage domain/type excluded by program | Scope changes |
| `blocked-fixture` | No deletable upload surface/account | Fixture obtained |
| `not-applicable` | No user file reaches storage/processing | — |

Rules: a surface is not covered by the form alone — API/mobile and
presigned paths are separate ledger rows; `signal` entries name the
missing sink evidence; cleanup status is part of every row.
