---
name: recon
description: Attack surface discovery — fingerprint first, then subdomains, DNS, tech detection, directory fuzzing, JS analysis, inventory building. Native tools first, websearch never for enumeration.
---

# RECON — FINGERPRINT FIRST, THEN ENUMERATE

**Recon is done when you know exactly what to test and in what order.**

Order is mandatory: SCOPE → TOOLS → FINGERPRINT → JS BUNDLE →
SUBDOMAINS → HOSTS → DIRECTORIES → INVENTORY.

---

## 0. SCOPE AND TOOLS (ALWAYS FIRST)

1. Resolve and record scope (see scope skill); reuse established authorization
   and existing notes. Pause tests with unresolved boundaries, not independent
   permitted work. A standalone scope file is not a prerequisite unless required.
2. Check tools ONE AT A TIME (see tool-doctor). A missing tool never
   stops recon — switch to its listed fallback immediately.
3. NEVER use websearch to enumerate subdomains. Search engines hit
   anti-bot challenges and return junk. Enumeration is a DNS job:
   subfinder → assetfinder/amass → crt.sh via the httpflow tool.

---

## 1. FINGERPRINT (5 min — BEFORE any wordlist)

Identify headers, server, framework, and WAF with small filtered calls:

```bash
curl -sI --max-time 20 "https://TARGET/" | head -30
curl -s --max-time 20 "https://TARGET/" | head -c 2000
curl -s --max-time 20 "https://TARGET/robots.txt" | head -40
curl -s --max-time 20 "https://TARGET/.well-known/security.txt" | head -20
```

Then test FRAMEWORK-SPECIFIC routes, not generic wordlists:

```
Next.js  → /_next/static/, /_next/data/<build>/, __NEXT_DATA__, JS chunks (see recon-js)
Nuxt     → /_nuxt/, __NUXT__
Django   → /admin/, csrfmiddlewaretoken patterns
Express  → standard Express routes, X-Powered-By
GraphQL  → /graphql, /api/graphql (introspection only if in scope)
Swagger  → /swagger, /api-docs, /openapi.json
```

Generic `/api/v1/health`-style guessing is the LAST resort: if three
framework-specific guesses 404, stop guessing blindly and go back to
the JS bundle (recon-js).

---

## 2. SUBDOMAINS — PASSIVE, NATIVE TOOLS FIRST

```bash
subfinder -d TARGET -all -o subfinder.txt
```

Fallback chain (first available wins):

1. `assetfinder --subs-only TARGET`
2. `amass enum -passive -d TARGET`
3. crt.sh via the httpflow tool (`action: request`,
   `url: https://crt.sh/?q=%.TARGET&output=json`), parse
   `name_value` fields — no jq required.
4. DNS resolve everything before probing (next section).

Immediately filter against the scope file (see scope skill) BEFORE
any resolution or probing:

```bash
grep -v -E '^(help|explorer|community)\.' subs.txt > subs-in-scope.txt
```

(Replace the exclusion pattern with the assessment's OUT-OF-SCOPE list.)

Certificate transparency and other passive sources are incomplete, time-bound
observations, not a complete host list. Record sources, query time, errors,
scope filters and the number of names observed. Do not call the discovered set
the entire wildcard or claim full coverage. Preserve unresponsive and blocked
hosts as unknown, with the conditions and a useful retry prerequisite.

Windows notes: prefer `nslookup` or PowerShell `Resolve-DnsName`
when dnsx is missing; check tools with `Get-Command <tool>`
(PowerShell) instead of `command -v`.

---

## 3. RESOLVE, THEN PROBE (ACTIVE)

```bash
dnsx -l subs-in-scope.txt -a -aaaa -cname -resp -o resolved.txt
httpx -l resolved.txt -sc -title -tech-detect -cdn -o alive.txt
```

Fallbacks: `nslookup`/`Resolve-DnsName` for DNS; `curl -s -o
/dev/null -w "%{http_code} %{url_effective}\n"` for probing.
Cap output (`head -100`), filter at fetch time (`--max-time 20`).
A 170KB response teaches nothing — re-fetch narrowly.

Check every redirect destination against scope before following it; automatic
redirect following can send requests to an unrelated or excluded host. A status
code alone does not establish an endpoint: compare a random nonexistent path
with the candidate's status, content type, body and relevant headers to detect
SPA shells, soft 404s and WAF responses. Liveness and fingerprinting are not
authorization or business-logic coverage.

---

## 4. DIRECTORIES AND APIS

- Framework-derived paths first (from sections 1 and recon-js).
- Then `ffuf -u https://TARGET/FUZZ -w common.txt -mc 200,301,302,403`.
- API surface: `katana -u TARGET -d 3 -jc`, keep `/api/` hits only.
- Sensitive files: `.env`, `.git/HEAD`, backups — one request each,
  stop at the first definitive answer per hypothesis (see runbook
  kill rules).

### 4.1 SPEC FIRST — NEVER GUESS WHAT A SPEC CAN TELL YOU

If the target exposes Swagger/OpenAPI, fetch the SPEC DOCUMENT, not
the UI page: `/openapi.json`, `/swagger.json`, `/v3/api-docs`,
`/api-docs`, `/swagger/v1/swagger.json`. The HTML UI at `/swagger`
contains no endpoint data. Enumerate the API from the spec's `paths`
— every operation, parameter, and schema — and diff it against what
the JS bundle uses (spec-only routes are prime untested surface).
Guessing REST paths from convention (`/rest/user/register`-style)
after a spec was reachable is a process failure: three 404 guesses
in a row means stop and go back to the spec or the bundle.

### 4.2 STANDARD SURFACE CHECKLIST (EVERY WEB TARGET, NO EXCEPTIONS)

Recon is not complete until each of these has a recorded answer
(found / absent / blocked), not just the interesting ones:

- `/robots.txt` and `/.well-known/security.txt` — disallowed paths
  are a map of what the operator thinks is sensitive.
- Static and file-serving roots: `/ftp/`, `/files/`, `/uploads/`,
  `/download/` — directory listings here are findings, not trivia.
- `/metrics`, `/debug`, `/actuator`, `/config` — observability and
  config exposure.
- Backup siblings of every discovered file and endpoint:
  `.bak`, `.old`, `.orig`, `.save`, `~`, `.swp`, and archive forms
  (`.zip`, `.tar.gz`) of served filenames.
- Public key and key-material directories the app links or implies
  (e.g. `/encryptionkeys/`, `/.well-known/jwks.json`).
- Client JS route extraction (recon-js) — the bundle's route table
  is part of the inventory, not an optional extra.

An observed exposure from this list (a listing, a backup file, a
public key) is FILED as a finding or explicitly dispositioned with
a reason — it never stays only in working notes.

### 4.3 CANVAS / WASM APPS — WHEN THE DOM IS EMPTY, THE API IS THE SURFACE

Some apps render everything into a `<canvas>` — Flutter web,
game-engine and design-tool builds, WASM front-ends. The browser
sees one canvas element and no widgets: `interactables` returns
nothing actionable and a snapshot shows text at best.

**Detection signal:** the page loads and holds state, but
`interactables` is empty (or returns only the canvas itself) and
the DOM carries a dominant `<canvas>` element or a WASM bootstrap
script.

**The switch is a procedure, not a preference:**

1. Stop spending calls on `click` / `fill_form` / `select` against
   the canvas. They cannot address canvas-internal widgets; every
   attempt is budget burned re-proving it.
2. Treat the network surface as the UI. Extract the endpoint map
   from the JS bundles and route registries (recon-js — compiled
   bundles carry the route table even when the DOM carries
   nothing) and observe the API calls the app itself makes.
3. Test those endpoints directly with `httpflow` sessions,
   including the actor differentials — they never needed the UI in
   the first place.
4. Record the surface in the inventory as
   `rendering=canvas; ui_automation=n/a`, its endpoints sourced
   from `bundle`, so the wrap-up reports it as network-tested —
   never as untested, and never as clean-by-emptiness.

---

## 5. INVENTORY OUTPUT

End recon with a ranked inventory, not raw tool output:

```
Endpoint | Auth | State-Changing | Priority | Source
/api/v1/users | Yes | Yes | HIGH (IDOR) | bundle
/graphql | Yes | Yes | HIGH (rich surface) | bundle
/admin | Yes(admin) | Yes | CRITICAL (privilege) | ffuf
/auth/reset | No | Yes | HIGH (password reset) | fingerprint
```

`Source` must be `bundle` or `fingerprint` for at least the top
entries — if every row says `wordlist`, redo sections 1 and recon-js.

---

## 6. READING THE OUTPUT — WHAT THE SIGNALS ACTUALLY MEAN

Raw tool output is not inventory. Interpret before ranking:

**Subdomain sources**
- The same name from three passive sources is corroboration, not
  three assets. Deduplicate first; count *resolved, distinct* hosts.
- A name that resolves to the wildcard address for every random
  string is wildcard DNS — probe one nonsense name (`zzz-nope.TARGET`)
  to establish the wildcard answer, and treat matching names as
  unproven until a vhost-aware probe differentiates them.
- Names pointing at third-party SaaS (helpdesk, status, marketing)
  are usually out of scope or untestable; tag them, do not queue them.

**httpx fields**
- `cdn` true means your requests hit an edge, not the origin: status
  codes and tech detection describe the CDN's behaviour. Note it;
  origin discovery is a separate, scope-checked question.
- Identical title + identical content length across dozens of hosts
  usually means one app behind many names (or a parking/SPA shell),
  not dozens of surfaces. Cluster by (status, title, length, tech)
  and test one representative per cluster first.
- A 403 from the CDN/WAF with a branded error body is a *live,
  protected* host — more interesting than a bare 200 marketing page.

**Tech detection**
- `tech-detect` matches signatures, not truth: a `Server` header is
  trivially spoofed and frameworks hide behind proxies. Treat each
  detection as a hypothesis the fingerprint step confirms or drops,
  and record which evidence confirmed it.
- Version strings, when real, prioritise: an end-of-life framework
  version moves the host up the queue for its known seams (per the
  matching `hunt-*` skill), not for generic scanning.

**ffuf / directory results**
- Calibrate first: request a known-nonexistent path and record the
  baseline (status, size, words). On SPA and catch-all hosts every
  word "hits" with the baseline signature — filter by deviation
  from baseline, not by status code. Use ffuf's auto-calibration
  (`-ac`) and size filters, and re-check any hit by hand.
- A 401/403 on `/admin`, `/api/internal`, backup or config paths is
  a positive signal (the path exists and is guarded); a 200 on the
  same paths with the baseline body is noise.

**katana / JS-derived endpoints**
- Endpoints harvested from bundles include dead routes, feature-flagged
  paths and other tenants' templates. An endpoint is inventory when a
  live request returns a non-baseline response; until then it is a
  candidate. Keep the two lists separate in the inventory (`Source`
  plus a `Verified` marker).
- Parameters are the payload of JS recon: an endpoint with object IDs,
  role flags or redirect targets in its parameters outranks ten
  parameterless GETs.

## 7. PRIORITISATION — SCORING THE INVENTORY

Rank every verified row with the same rubric so the hunt order is
defensible and resumable:

| Signal | Points |
| --- | --- |
| Authenticated surface with object identifiers (IDOR/BOLA shape) | +3 |
| State-changing (POST/PUT/DELETE, uploads, payments, invites) | +3 |
| Handles money, credentials, PII, files or admin functions | +3 |
| Confirmed framework with known test seams (GraphQL, OAuth, JWT) | +2 |
| Multiple consumers/versions of the same object (export, mobile, v1) | +2 |
| Unauthenticated state-changing or reset/verify flows | +2 |
| Static content, marketing, third-party SaaS | 0 |

P1 = 6+, P2 = 3–5, P3 = below. Ties break toward *authenticated,
state-changing, object-bearing* — that is where bounty-grade findings
concentrate. Record the score in the inventory; when a P1 row is
exhausted, its tested-negative result is written back before moving
on, so a resumed session never re-buys the same recon.

## 8. HANDOFF CRITERIA — WHEN RECON IS DONE

Recon ends per-surface, not per-clock. A surface is handed off when:

```
[ ] Host/endpoint verified live (non-baseline response), scope-checked
[ ] Auth requirement and actor types recorded
[ ] State-changing behaviour and object identifiers noted
[ ] Framework/seams confirmed from evidence, not just signatures
[ ] Priority scored; owning hunt skill named (below)
[ ] Candidates that failed verification stay listed as unverified
```

Route by seam: object IDs and actor boundaries → `hunt-idor`;
API shape, mass assignment, rate limits → `hunt-api`; GraphQL →
`hunt-graphql`; login, reset, session, MFA → `hunt-auth-bypass` and
`hunt-account-recovery`; tokens → `hunt-jwt` / `hunt-oauth`; uploads
→ `hunt-upload`; anything injection-shaped → `hunt-sqli` /
`hunt-nosql` / `hunt-ssti` by engine evidence; URL-fetching features
→ `hunt-ssrf`. A surface with no owning skill named is not handed
off — it is a recon gap.

**Re-recon triggers:** a new subdomain source lands, a JS bundle
changes (new build ID), a hunt skill reports an undocumented sibling
surface, or scope changes. Recon is a loop back, not a phase that
closes forever.

## False-positive traps

- **Wildcard everything:** DNS wildcard + SPA shell + CDN catch-all
  can manufacture hundreds of "assets" from zero real surface. The
  baseline comparisons in sections 3 and 6 exist to kill these.
- **Scope bleed via redirect/CDN:** an in-scope name CNAMEs to a
  third-party platform; the platform is not in scope just because
  the name is. Test the name's first-party behaviour only.
- **Counting signatures as coverage:** a tech-detect hit is not a
  tested framework, and a wordlist run is not directory coverage.
  The inventory distinguishes observed, verified and tested.
- **Stale passive data:** CT logs and search caches hold dead hosts
  and previous tenants. Unresolved or third-party-answered names are
  recorded as unknown with their source and date, never as assets.

## Reporting checklist

```
[ ] Scope exclusions applied before any probing; filters recorded
[ ] Sources, query times and errors logged per enumeration pass
[ ] Wildcard/baseline behaviour established for DNS, HTTP and fuzzing
[ ] Inventory rows verified live, clustered, scored and routed to
    an owning hunt skill
[ ] Top rows sourced from bundle/fingerprint, not wordlist alone
[ ] Unverified candidates and unresponsive hosts listed as unknowns
[ ] No claim of complete coverage beyond what sources support
```
