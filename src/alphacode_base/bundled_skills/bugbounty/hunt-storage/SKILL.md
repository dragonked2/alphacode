---
name: hunt-storage
description: File upload and object storage — extension and content-type bypass, server-side processing, filename and path handling, presigned URL scope and expiry, and bucket/download endpoint authorization. Combines upload flaws with the storage ACL flaws that make them permanent.
---

# FILE UPLOAD AND STORAGE HUNTING

**Core:** an upload is two systems. The **app** validates the file; the **store**
holds it. Most teams test the first and assume the second. Upload + weak bucket
ACL is one of the most reliable chains in bug bounty, and it is entirely
missed by generic scanners.

---

## PART 1 — THE UPLOAD

### The validation checklist
```bash
curl -s -X POST -H "Authorization: Bearer $TOKEN" \
     -F "file=@test.svg;type=image/png"        "$B/api/upload"
curl -s -X POST -H "Authorization: Bearer $TOKEN" \
     -F "file=@test.php;type=image/png"        "$B/api/upload"   # mismatch
curl -s -X POST -H "Authorization: Bearer $TOKEN" \
     -F "file=@shell.phtml;type=image/png"     "$B/api/upload"   # alternate exec ext
curl -s -X POST -H "Authorization: Bearer $TOKEN" \
     -F "file=@test.png.jpg"                   "$B/api/upload"   # double extension
curl -s -X POST -H "Authorization: Bearer $TOKEN" \
     -F "file=@test.png%00.php"                "$B/api/upload"   # null byte (older stacks)
```

| Claim in the UI | Test |
|-----------------|------|
| "Images only" | upload a text file, a `.svg`, a `.html` |
| "Max 5 MB" | 5 MB + 1 byte; also a declared small size with a large body |
| "JPG/PNG only" | `.jpeg`, `.jfif`, `.webp`, `.avif`, `.svg` |
| "Safe filename" | non-ASCII, spaces, `..`, absolute path, `%00`, 255-char name |
| "Re-encoded on upload" | upload a file whose bytes you know; re-download and compare |

**SVG is the highest-yield bypass.** It is an image by MIME type, renders in a
browser, and can carry script. An SVG upload served from the same origin is a
stored-XSS finding, not an "SVG is an image" non-finding.

### Server-side processing is the real target
```bash
# ImageMagick / libvips / ffmpeg — the "harmless image" is the payload carrier
convert 'label:"https://x"' out.png          # older ImageMagick delegates
# SVG -> raster conversion executes embedded content on many toolchains
# PDF uploads: JS in a PDF viewer, XXE in the parser, SSRF via external refs
# Office docs: macros, external template refs (DDE), embedded OLE objects
```
Identify the processing library from headers, response format, or timing, then
check the version against known issues. Report *"a PDF is processed and the
parser is version X, which is affected by CVE-Y"* only if you can name the CVE
and the path.

---

## PART 2 — THE STORE (where the real findings live)

### Download endpoint authorization — run the 3x3 matrix
```
/api/files/{id}/download   with A's token and B's file id
/api/files/{name}          with a guessed or leaked name
/api/attachments/{id}      unauthenticated
```
A sequential or guessable file id plus a missing ownership check is a plain
IDOR over every user's attachments. Use `control-verification`.

### Presigned URL flaws
```bash
# Do the params actually bind the signature?
curl -s "$PRESIGNED" &expiry=<epoch+99999>          # extended expiry
curl -s "$PRESIGNED" &content-disposition=attachment
curl -s "${PRESIGNED%.jpg}.sql"                      # sibling object, same prefix
# Reuse: is the URL single-use, or a bearer credential good for a week?
# Does it work after the object is deleted or the account is disabled?
```
Finding: *presigned URL is valid for 7 days with no content-type binding* —
that is a real access-control finding, and it is a *design* finding, not a
filter bypass.

### Bucket ACL
```
public-read?          does listing work?  does the CDN expose it?
object-level ACL?     public READ but not WRITE is still a finding
block-public-access?  is it actually enforced, or just set?
```
Report the **policy**, not the objects. "The bucket permits anonymous GET on
all objects" is the finding; enumerating the contents is not your engagement.

---

## PART 3 — PATH HANDLING

```bash
-d '{"filename":"../../../etc/passwd"}'
-d '{"filename":"..%2f..%2f..%2fetc%2fpasswd"}'
-d '{"path":"uploads/../../../../app/config.py"}'
-d '{"url":"file:///etc/passwd"}'                    # if the app fetches by URL
```
For a traversal that reads, prove it with **one** non-sensitive target that
demonstrates the class — a config file, or a second user's own upload. Never a
system credential file, and never anything you then use.

---

## IMPACT BOUNDARY

Uploads and buckets are where testers most easily cause lasting damage. The
boundary is about **what you leave behind**.

```
Upload bypass proven   -> STOP. Do not upload a shell, webshell, or executable.
                          Do not leave any file on their server.
Weak ACL proven         -> STOP. Do not enumerate the bucket. Do not download
                          other users' files.
Presigned flaws proven  -> STOP. Do not mint URLs for objects you do not own.
Traversal proven        -> STOP. One read. No credential reuse.
SVG XSS proven          -> STOP. Do not build a cookie-stealing payload.
```

**Always upload a benign file, note its URL, and delete it if there is a delete
endpoint.** A report that says "I uploaded `proof.txt` and it was stored as
`/uploads/a3f9/proof.txt`" is complete. One that includes a working payload is
an incident you caused.

---

## SEVERITY

```
Upload → RCE via server-side processing              -> Critical
Arbitrary file write to a served path                 -> Critical
Public bucket exposing all user uploads/PII          -> Critical
Stored XSS via SVG on the app origin                  -> High
IDOR over another user's attachments                 -> High
Presigned URL valid indefinitely / no content bind   -> High
Path traversal reading source or config               -> Medium-High
Executable accepted, not proven reachable             -> Medium
Upload accepted, no demonstrated impact              -> Low
```

Use `severity-engine`, and be strict about the difference between *accepted* and
*reachable*. A `.php` upload stored in a bucket that is never executed by a web
server is a Medium, not a Critical — overstating it is the most common way
upload reports get closed.

---

## FIXTURES AND CONTROLS

Storage findings are dismissed when the reviewer cannot tell a policy
failure from normal sharing. Set the fixtures up first:

- **Two accounts, one file each.** Account A uploads `a-canary.txt`
  containing a unique synthetic string; account B uploads its own. Every
  authorization claim is "B (or anonymous) retrieved A's canary bytes" —
  never "B got a 200."
- **Entitled control.** A downloads its own file through the normal
  endpoint and the canary matches. This proves the fixture, the endpoint,
  and the expected path all work.
- **Negative control.** B requests a file on a route that *does* check
  ownership (most apps have one — a signed-URL-only route, a settings
  export) and is denied. The contrast is what makes the unchecked route a
  finding rather than a design question.
- **Public-baseline control.** If the product has intentionally public
  uploads (avatars, public attachments), capture one behaving publicly.
  Your claim must be about the *private* class; the baseline proves you
  know the difference.
- **Cleanup fixture discipline.** Every uploaded test file is listed in
  your notes with its URL and deleted at the end where a delete path
  exists. A leftover `proof.txt` is litter; a leftover executable test
  file is an incident.

## WORKED EXAMPLE — PRESIGNED URL THAT OUTLIVES ITS PURPOSE

```text
1. A uploads a-canary.txt (private). App returns a presigned GET URL,
   Expires = +7 days, signature covers the object key only.
2. Control: B, unauthenticated, requests the object's plain bucket URL
   → 403. The bucket itself is private; the URL is the only path.
3. Test 1 (lifetime): the URL still works after A deletes the file and
   re-uploads a different one under the same key → the "deleted" canary
   content is served from cache/signature validity, not from a live ACL.
4. Test 2 (binding): appending &response-content-disposition=attachment
   and changing the filename parameter both succeed → the signature does
   not bind response headers, so the URL can be re-presented as a
   download of arbitrary name.
5. Test 3 (revocation): A disables its account in settings; the URL still
   returns 200. Nothing in the object's lifecycle revokes it.
Finding: presigned URLs are 7-day bearer credentials with no content or
header binding and no revocation on delete/disable. Demonstrated entirely
on A's own fixture; no other user's object was touched.
```

## FALSE-POSITIVE TRAPS

- **The file was public by design.** Avatars and public attachments are
  *supposed* to be anonymously reachable. Check the product's own sharing
  model (and the fixture's privacy setting at upload time) before claiming
  an ACL failure.
- **Your own file, your own session.** A "cross-account" download tested
  in a browser where A's session was still active proves nothing. Use
  isolated sessions or raw HTTP with explicit tokens per actor.
- **CDN cache, not ACL.** A deleted file still served may be edge cache
  TTL, not a storage policy failure. Re-test after the TTL, with a
  cache-busting variant, and state which layer served the bytes.
- **Accepted ≠ stored ≠ reachable.** An upload endpoint returning success
  for a blocked extension may have quarantined or renamed the file.
  Retrieve it (as the owner) and confirm the stored name, type, and
  serving path before claiming a bypass.
- **Presigned URL "never expires"** that actually carries an expiry you
  did not decode. Parse the signature parameters (`Expires`, `X-Amz-Date`
  + `X-Amz-Expires`) and quote the computed validity window in the report.

## REPORTING CHECKLIST

```
[ ] Fixtures: A's and B's canary files, upload receipts, stored URLs
[ ] Entitled control, negative control, and public-baseline captured
[ ] Claim matched on canary bytes, with the actor/session for each request
[ ] For ACL findings: the policy is stated (who can do what), not a
    content listing; no other users' objects enumerated or downloaded
[ ] For presigned findings: decoded expiry window, binding tests
    (key/header/disposition), revocation tests (delete, disable)
[ ] Accepted vs stored vs reachable distinguished for every bypass claim
[ ] All test files deleted or their URLs handed to the program in the
    report; nothing executable left behind
```
