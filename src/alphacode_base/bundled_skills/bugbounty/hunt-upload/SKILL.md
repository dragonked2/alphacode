---
name: hunt-upload
description: File upload hunting — extension/MIME confusion, magic-byte and parser differentials, AV-scan races, zip/tar slip, image-pipeline SSRF and XXE, storage ACL and presigned-URL abuse, stored XSS via served uploads. Pairs with hunt-storage, hunt-path-traversal, hunt-xss.
---

# FILE UPLOAD — Advanced Guide

**Core:** An upload feature is three systems that must agree — the validator (what the app thinks the file is), the processor (what parsers/converters/scanners think it is), and the server (what the storage layer serves it as). Findings live in their disagreements, and in the window between "stored" and "scanned".

## 1. VALIDATOR vs SERVER (the type seam)

- **Extension games:** double extensions (`file.php.jpg`, `file.jpg.php` under Apache multi-views / misconfigured handlers), trailing dot/space (Windows), null byte in legacy stacks, case (`FILE.PHP`), alternate executable types for the actual stack (`.phtml`, `.jsp`, `.jspx`, `.aspx`, `.ashx`, `.shtml`, `.cgi`, `.py` in cgi dirs, `.svg` everywhere).
- **Content-Type trust:** upload a script with `Content-Type: image/png` — if the server stores/serves by the declared type or the extension alone, one of the two checks is decorative.
- **Magic bytes:** file that *starts* as a valid image and *contains* a script (GIF89a + payload) — served-as-image is safe, served-by-extension is RCE; know which your target does before claiming impact.
- **Rename behavior:** server-preserved original filename = path traversal (`../../`) and stored-XSS-via-filename candidates; server-generated names kill those but test predictable naming (sequential ids, hash of content = dedupe collisions across users).
- **SVG is code:** SVG upload served inline from the app's domain = stored XSS (script in SVG executes in the serving origin). Also XXE in SVG/XML parsers. Content-Disposition: attachment and a separate download domain are the fixes — their absence with inline serving is the finding.

## 2. PROCESSOR DIFFERENTIALS

- **Image pipelines:** ImageMagick/GraphicsMagick delegate abuse (the ImageTragick family lives on in forks), libvips/Sharp SSRF via crafted image URLs in resize-from-URL features, EXIF parsers, thumbnail workers that follow embedded URLs or read local files (pair with `hunt-ssrf`).
- **Archive extraction (zip/tar slip):** entries with `../`, absolute paths, and symlinks followed on extraction write outside the target dir. Test all three — many extractors block `../` but follow symlinks created by an earlier entry in the same archive.
- **Document parsers:** OOXML = zip + XML (XXE in docx/xlsx, external template/OLE references), PDF parsers (JavaScript, embedded-file extraction, Ghostscript command injection in older pipelines), CSV opened as formula (`=`, `+`, `-`, `@` leading cells = spreadsheet formula injection on export/open).
- **Video/media metadata:** ffmpeg argument injection via crafted metadata/filenames in legacy wrappers; subtitle parsers rendering HTML.
- **Polyglots:** files valid as two formats (image+zip, PDF+HTML) — the question is always which consumer sees which format.

## 3. THE SCAN WINDOW (AV / moderation races)

- Upload → file is immediately reachable at its final URL → AV/moderation verdict arrives seconds later and *moves* or *deletes* it. Anything fetched in the window wins. Test reachability timing with a benign EICAR-class marker where the program permits, or an innocuous unique file.
- Replace/overwrite races: upload benign file, pass checks, then overwrite the same key/name with the payload before processing reads it (TOCTOU — pair with `hunt-race`).
- Chunked/multi-part assembly: scanners that inspect per-chunk miss payloads split across chunk boundaries that the assembler rejoins.
- "Quarantine" buckets that are themselves web-reachable or listable (pair with `hunt-storage`).

## 4. STORAGE & DELIVERY

- Uploads served from the *application's own origin* with attacker-controlled content type = stored XSS by design; uploads on a sandboxed domain with `Content-Security-Policy: sandbox` is the correct pattern to measure against.
- Presigned upload URLs: scope (key prefix not bound to the user → overwrite another user's object), content-type/length not signed, lifetime, and reuse. Presigned *download* URLs that never expire for private files.
- Overwrite semantics: can user B upload to user A's object key (same filename/id)? Versioning that keeps "deleted" files publicly reachable.
- Metadata control: attacker-set `Cache-Control`, `Content-Disposition`, or `x-amz-meta-*` on upload persisting to delivery (cache poisoning and forced-download bypass — pair with `hunt-cache-poisoning`).

## 5. BUSINESS SEAMS

- Quota/count checks done client-side or pre-upload only (upload 10GB, or 10,000 files, in one account) — demonstrate modestly.
- Avatar/file flows that fetch a *URL* instead of a file = SSRF with an upload costume; file-type checks happen on the fetched response's declared type.
- Import features (import users, import products, import from URL/file) are upload features with parser privileges — route them through §2.

## REPORTING CHECKLIST
- State which of the three systems disagreed (validator/processor/server) and show the served response (headers + body) from the app's real origin.
- RCE claims need the executed output of a harmless command on your own uploaded file; "the file was accepted" alone is informational.
- For races, give timings: stored-at T, reachable-at T, scanned/deleted-at T+n.
- Note the serving domain and cookie scope — impact of stored content depends entirely on which origin serves it.

## 6. THE THREE-WAY TYPE DIFFERENTIAL (proxy ≠ app ≠ storage)

§1 covers validator vs server; in modern stacks there are *three* classifiers and each pair can disagree:

- **Edge/proxy layer:** CDN or WAF inspects the multipart body — often checks only the *first* file part, the declared `Content-Type` header of the part, or a truncated prefix. A payload in the second part, or after 1MB of padding, passes the edge and reaches the app intact.
- **Application layer:** framework MIME sniffing (`finfo`, `mime_content_type`, framework guessers) works off magic bytes; the app may *also* trust the client-supplied part `Content-Type` for the storage decision while using magic bytes for the accept/reject decision — two different answers inside one request.
- **Storage/delivery layer:** S3/GCS serve whatever `Content-Type` was stored with the object; if that value came from the upload request, the validator's opinion never reaches the browser.

TEST MATRIX (one variable at a time, benign marker content)
```
filename        part Content-Type   magic bytes     → record: accepted? stored as? served as?
file.php        image/png           GIF89a          → edge/app/storage disagreement map
file.png        application/x-php   GIF89a
file.svg        image/svg+xml       <svg onload=…>  → inline serve from app origin = stored XSS
file.html       text/plain          <html>…         → served as text/html anywhere = XSS carrier
```
- The finding is the *row* where accept, store, and serve disagree in your favor — report that row verbatim with the three observed values.

### Filename as a control channel
Beyond §1 traversal: filename used as the storage *key* verbatim (overwrite §4), filename reflected into a page without encoding (stored XSS without any file content), filename reaching a shell command in a processing worker (`convert "NAME" …` — spaces, `$()`, backticks, leading `-` parsed as a flag), and overlong/unicode-normalized names colliding with an existing object (NFKC folding, case-folding filesystems: `FILE.PNG` overwrites `file.png`).

DETECTION SIGNALS
- Accepted upload returns a URL whose extension differs from what you sent (silent rename = the app re-derives type somewhere — find where).
- Same file accepted via web UI but rejected via API (or reverse) → two validators, one is weaker; hunt through the weak one, report the inconsistency.
- Error messages naming the checking library ("unsupported file type" from the framework vs a custom string) tell you which layer rejected you — work on that layer, not blindly on payloads.

## 7. PAYLOAD CARRIERS AND THE SCAN RACE, DEEPENED

- **SVG/XML as the universal carrier:** one SVG can carry stored XSS (inline serve), XXE (parser reads it as XML), and SSRF (`<image href>` / external entity fetched by the thumbnailer) simultaneously. Test all three consumers of the same file — a fix for one (e.g. `Content-Disposition: attachment`) often leaves the parser-side XXE untouched because the *processor* still parses it.
- **Image parsers:** metadata is executable surface — EXIF/XMP strings rendered unencoded in admin galleries (stored XSS via metadata, no script file needed), and crafted dimensions/palettes that crash or hang the thumbnail worker (demonstrate once, modestly — a worker DoS proof is one file, not a flood).
- **Archive cross-reference:** §2 covers slip on extraction; add link-semantics — an archive whose later entries are symlinks *into* the extraction tree pointing at app config, and hardlinks to absolute paths on stacks that preserve them. Extractors differ per entry type; test `../`, absolute, symlink, hardlink as four separate cases.
- **AV-scan race, precisely:** the exploitable window is *stored-and-reachable* → *verdict*. Measure it: poll the file URL from upload-complete until the verdict changes its status; report window length. Variants that widen it: scan verdict enforced on the *listing page* but not the direct object URL; verdict cached per filename (upload clean `a.png`, get "clean", overwrite same name with payload — §3 TOCTOU); async processing queues where a backlog is the vulnerability's amplifier, stated as observed timings only.

## 8. PROOF DISCIPLINE (non-negotiable)

- **Benign markers only.** Proof file = a unique plain-text marker (your handle + timestamp + a canary string) that proves *reachability* and *served content type*. Execution proof, only where the program's rules explicitly allow it: a harmless info page (phpinfo-class) or an arithmetic echo (`echo 7*7`-style output) on **your own uploaded file** — never a web shell, never a reverse connection, never reading files beyond the marker you planted.
- **Stop at reachability** when the program forbids code execution proofs: accepted + stored + served with attacker-controlled type from the app origin, with the disagreement row from §6, is a complete report. Do not "upgrade" it against policy.
- **Own objects only:** overwrite/traversal proofs target files and paths you created. Never overwrite, delete, or scan-race another user's object to prove key control — create a second account you own for cross-user tests.
- **Clean up:** delete proof uploads after reporting where the platform allows; a leftover marker in production storage is litter, and a leftover executable proof is a liability.

## FALSE-POSITIVE TRAPS
- File "accepted" but quarantined, renamed to a random key, and served as `application/octet-stream` from a sandbox domain — that is the control working; the 200 on upload is not the finding.
- Scanner verdict pending at test time mistaken for a race — poll until verdict; a 2-second async scan with the object unreachable throughout is not a window.
- Stored "XSS" in SVG served with `Content-Security-Policy: sandbox` or `Content-Disposition: attachment` — verify actual execution context in a browser before claiming.
- CDN-cached copy surviving after the origin deleted the file — cache residue is a note, not the upload bug.

## REPORTING CHECKLIST — ADDITIONS
- Include the §6 disagreement row (sent vs accepted vs stored vs served type) and the serving origin + cookie scope.
- For races: upload-complete time, first-reachable time, verdict time, and what a fetch inside the window returned.
- State the proof ceiling you used (marker / info-page / stopped at reachability) and the program rule that set it.

## 9. SURFACE AND CONTRACT FIRST — A GET IS NOT AN UPLOAD TEST

Measured zero: upload "attempts" were `GET /upload` and urlencoded
`name=…&data=…` bodies — no multipart request was ever sent, so the
class was never tested despite being logged as tried. Before any
payload matrix:

1. **Find the real surface.** Crawl authenticated pages for
   `enctype="multipart/form-data"` forms and `input[type=file]`;
   check API docs/OpenAPI for file parameters; look for avatar,
   attachment, import, document, and media features. A guessed
   `/upload` path returning a page is a lead, not a surface.
2. **Read the contract off the form**: field name, accepted types,
   size hints, required companion fields, and where the result is
   served from. The field name comes from observation, never invention.
3. **Send a real multipart request.** With `httpflow`, use the
   `multipart` parts parameter (file part: name, filename,
   content_type, value/content_base64) — a urlencoded or JSON body
   with a filename in it does not exercise the upload handler and
   must be recorded as *not tested*, not as a negative.
4. **Benign marker first.** One plain-text/image marker file proves
   accept → store → serve (URL, served content type, origin) before
   any extension/MIME matrix. If the marker cannot be retrieved,
   that retrieval gap is the next probe — impact claims wait.
5. Only then run §1/§6 differentials, one variable at a time, and
   follow every accepted file to its served URL with a second
   identity where cross-user reachability is the claim.
