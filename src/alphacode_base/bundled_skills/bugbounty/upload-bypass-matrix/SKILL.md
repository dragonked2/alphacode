---
name: upload-bypass-matrix
description: File upload bypass matrix — defense to bypass checklist (extension blacklist whitelist double extension, MIME spoofing, magic bytes, polyglot EXIF, filename traversal null byte trailing dot, htaccess web.config, SVG stored XSS, zip slip, scan-window race, LFI include of uploaded file) with automation pattern and attempt guarantee. Companion to hunt-upload differentials.
---

# UPLOAD BYPASS MATRIX — WALK THE ROWS, DON'T IMPROVISE

hunt-upload explains the seams (validator vs server, processor
differentials, scan window, storage/delivery, three-way type
differential). This matrix makes the sweep enumerable: identify
which defense is actually present, then execute its row and every
cheaper row above it. An upload surface that got three ad-hoc tries
is untested, not clean.

## BASELINE FIRST

Upload a benign marker file with a unique string. Establish: where
it lands (response link, predictable path, fuzz if unlinked), how
it is served (content-type, disposition, origin — same site or
sandbox domain), whether the name is preserved/renamed/randomised,
whether content is re-encoded. Every bypass verdict is measured
against this baseline: stored? reachable? served as what? executed
or rendered in whose context?

Proof discipline: harmless unique-string marker, never a real shell
on production; demonstrate the execution/rendering context minimally
and stop. SVG/HTML stored XSS is a full finding even when code
execution is impossible.

## THE MATRIX

```
defense present              bypass rows to execute
───────────────────────────  ─────────────────────────────────────────
none                         executable extension directly; HTML/SVG
client-side JS check only    raw request without the JS (proxy swap:
                             legit upload intercepted, name+body swapped)
extension blacklist          alternate executable extensions for the
  (.php blocked)             stack (.phtml .php3-7 .phar .pht .inc;
                             .aspx/.ashx; .jsp/.jspx; .cfm…) — automate
                             the full extension list, check stored AND
                             executed, not just accepted
case-sensitive blacklist     mixed-case extensions (.pHp) — server/FS
                             may fold case where the checker doesn't
whitelist (images only)      double extensions, cartesian: every
                             executable ext × every allowed ext, both
                             orders (shell.php.jpg / shell.jpg.php) —
                             checker reads one dot-segment, server
                             handler another
MIME / Content-Type check    spoof part header to image type, keep
                             executable name+body
magic-byte check             prepend valid image header (GIF89a; /
                             PNG / JPEG magic) before payload
content inspection /         polyglot: payload in EXIF comment or
  partial re-encode          metadata of a real image; metadata that
                             survives processing; if fully re-encoded,
                             pivot to SVG-XSS / stored content classes
filename handling weak       traversal in filename (../../name) to a
                             web-served dir; null byte (legacy);
                             trailing dot/space/semicolon; name
                             collision overwrite of existing files
config upload allowed        .htaccess (Apache: make image ext execute)
                             / web.config (IIS equivalent)
upload dir not executable    LFI/include of the uploaded file (any
  or location unknown        extension executes); scan-window race
                             (request before AV/moderation deletes);
                             SVG/HTML stored XSS; zip extraction
                             traversal (zip-slip), XXE via docx/xlsx,
                             CSV formula injection on export-open
auth required                anonymous upload routes elsewhere: other
                             services/ports, API versions, import/
                             avatar-by-URL (SSRF seam), support-ticket
                             attachments viewed by staff
```

Also per surface: size/count limits and their enforcement point,
per-user quota races (parallel uploads past quota), content-type
served vs uploaded (sniffing), filename reflected into pages
(stored XSS via name), metadata retained and served (EXIF location
of other users' uploads), malware-relay (file served to others
under trusted domain).

## AUTOMATION PATTERN

Script the matrix, don't hand-click it: iterate candidate
(name, content-type, body) triples; upload marker; request the
stored file; classify by oracle — rejected / stored-not-served /
served-as-download / served-inline / executed / rendered. The
classifier compares against the baseline response (status, size,
content-type, marker presence, execution marker). Report which
triples crossed which boundary; a 200 on upload alone proves
nothing. Rate-limit and clean up test files where the program
expects it.

## VERDICT & COVERAGE

Each row ends: defense held (name the bypasses tried), bypassed
(finding: boundary crossed + context + who is affected), or not
applicable (defense absent — say which). Rows BUSL-08/09 in
wstg-coverage. Severity: code execution > stored XSS in staff/
shared surface > same-origin content serving > quota/relay abuse;
scale by who can upload (anonymous > authenticated) and who views.

## TOOLING

Drive the matrix with httpflow `multipart` parts (field and file
parts with explicit filename and content_type, `content_base64` for
binary bodies) so every triple is a recorded exchange, and
action=race with `race_count` for the scan-window and quota rows.
Read the stored file back with `raw:true` when the verdict depends
on exact served bytes or content type — the default display strips
script blocks, which is precisely where an SVG/HTML stored-XSS
marker lives.
