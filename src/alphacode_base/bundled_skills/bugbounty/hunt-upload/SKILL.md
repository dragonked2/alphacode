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
