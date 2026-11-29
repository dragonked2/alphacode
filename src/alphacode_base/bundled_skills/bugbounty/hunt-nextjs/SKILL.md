---
name: hunt-nextjs
description: Next.js / React Server Components hunting — middleware matcher differentials, Server Action authorization, RSC payload leaks, cache poisoning of RSC/ISR responses, image-optimizer SSRF, tRPC procedure authorization. Pairs with hunt-api, hunt-cache-poisoning, hunt-ssrf.
---

# NEXT.JS / RSC — Advanced Guide

**Core:** Next.js puts three different parsers in front of your request — the edge middleware, the Node server, and the RSC renderer — and they disagree about paths, headers, and identity. Most Next.js findings are those disagreements, plus the classic mistake of trusting that "the page checked auth" when the data path (Server Action, route handler, RSC payload) didn't.

## 1. MIDDLEWARE DIFFERENTIALS

Middleware is a *matcher*, not a wall. For every protected route, test whether middleware and the page disagree:
- **Header-based bypass class (CVE-2025-29927 pattern):** internal subrequest headers (`x-middleware-subrequest` and successors) must never be trusted from the edge. On self-hosted/older versions, sending the header skipped middleware entirely. On current versions, test the same idea against any custom middleware that trusts `x-*` headers set by "the platform".
- **Matcher gaps:** paths the matcher regex misses but the route still serves — trailing slash, double slash, `..;` / encoded separators (`%2e%2e`, `%2f`), case differences on case-insensitive filesystems/proxies, `.json` / `?_rsc=` suffixes, locale prefixes (`/en/...` vs `/...`) when i18n rewrites happen after middleware.
- **Rewrite vs redirect:** middleware that *rewrites* unauthenticated users to /login can still render the protected RSC payload in the response body — check the raw response, not the rendered page.
- **Edge vs origin:** middleware runs at the CDN edge; direct-to-origin access (origin IP/host leak) skips it entirely. If middleware is the only auth layer, origin discovery (see `recon-deep`) is the bypass.

## 2. SERVER ACTIONS

- Every exported Server Action is a public POST endpoint (action id in the `Next-Action` header / RSC payload), regardless of which page uses it. Enumerate action ids from page payloads and JS chunks, then call actions *without* the page's preconditions.
- **Auth inside the action, not the page:** an action that relies on the page having checked the session is callable directly by anyone who has the id. Test every action unauthenticated and as the wrong user (BOLA on action arguments — pair with `hunt-idor`).
- **Argument trust:** actions receive fully client-controlled arguments. Hidden form fields, "server-only" ids, prices, role flags in action payloads are attacker input — test mass-assignment shapes (`hunt-api`).
- **Redirect/type confusion:** actions returning `redirect()` after mutation; error digests leaking stack/data in production responses.

## 3. RSC PAYLOAD & DATA LEAKS

- Append `?_rsc=<random>` (or send `RSC: 1` / `Next-Router-State-Tree` headers) to pages: the flight payload contains the serialized component tree — look for props the UI never renders: other users' data fetched server-side then filtered client-side, internal flags, draft/preview content, admin-only fields.
- Prefetch responses (`?_rsc=` on links) are cached aggressively and may be served across users by a misconfigured CDN — a private page's flight payload in a shared cache is `hunt-cache-poisoning` with the RSC key.
- `generateStaticParams` / ISR pages built with one user's data and served to all (build-time data bleed), and draft-mode/preview cookies enabling unpublished content (`/api/preview` secret strength).

## 4. ROUTE HANDLERS & CACHING

- Route handlers (`route.ts`) default to static optimization in some versions/configs: a GET handler reading cookies/headers without opting into dynamic rendering can be *cached and shared*. Test authenticated GET handlers from a second account and look for the first user's data.
- `fetch()` inside server components caches across requests by default — per-user API responses cached in the Data Cache keyed without the auth header = cross-user leak. Differential: same URL, two accounts, compare bodies and `x-nextjs-cache` / CDN cache headers.
- ISR revalidation endpoints and on-demand revalidation APIs: weak/absent secret = attacker-controlled cache regeneration (content injection into static pages).

## 5. IMAGE OPTIMIZER & PROXIES

- `/_next/image?url=` is an SSRF-shaped proxy: test internal addresses, cloud metadata, redirect chains to internal hosts, and SVG passthrough (stored XSS when `dangerouslyAllowSVG` or content-type sniffing). Pair with `hunt-ssrf`.
- Remote-pattern allowlists that match by prefix/substring (`*.target.com` vs `target.com.attacker.com`) are the usual seam.
- Rewrites in `next.config` acting as an open proxy to internal services (`/api/:path*` → internal backend) inherit every backend auth assumption.

## 6. tRPC (usually deployed with Next.js)

- Procedures are typed, not authorized: enumerate the procedure map from client bundles, then call `publicProcedure`-looking mutations that mutate other users' objects (the router file's procedure names are the attack surface list).
- Batch requests (`?batch=1`) mixing a permitted query with a privileged mutation; input validation via zod checks *shape*, not *ownership* — every id argument is a BOLA candidate.
- Subscription/websocket procedures authenticating once at handshake and never re-checking on topic change (pair with `hunt-realtime`).

## 7. FIXTURES AND CONTROLS

Next.js differentials are easy to hallucinate from a single response. Set up
the controls before probing:

- **Two accounts, one canary object each.** Create a private page or record
  under account A containing a unique synthetic string. Every leak claim is
  "B's response (or an anonymous response) contains A's canary bytes" —
  matched in the raw body, never inferred from a rendered page.
- **Layer map for the target route.** Record which layers are present for
  the route under test: CDN cache headers (`x-nextjs-cache`, `cf-cache-status`,
  `age`), middleware evidence (redirects/rewrites on sibling paths), and
  whether the route is static, ISR, or dynamic (`x-nextjs-prerender`,
  response timing). A "middleware bypass" against a route middleware never
  guarded is a fixture error, not a finding.
- **Entitled control.** A loads the protected route normally and the canary
  renders. **Negative control:** a sibling route that *does* enforce auth in
  the handler returns 401/403 to B — proving the app can check, and this
  path doesn't.
- **Cache isolation.** Repeat every cross-user test with a cache-busting
  query parameter and compare against the un-busted response; note which
  one the claim rests on.

## 8. WORKED EXAMPLE — ROUTE HANDLER CACHED ACROSS USERS

```text
Target: GET /api/profile/export (route handler reading the session cookie)
1. A (logged in) requests it → 200, body contains A's canary email token.
   Response headers: x-nextjs-cache: MISS, no Cache-Control: private.
2. B (logged in, different account) requests the same URL within the ISR
   window → 200, body still contains A's canary. x-nextjs-cache: HIT.
3. Negative control: B requests /api/profile (a dynamic handler) → B's own
   data only. The app distinguishes users elsewhere; this handler doesn't.
4. Cache-bust repeat: B requests /api/profile/export?cb=2 → MISS, B's own
   data. Confirms the shared cache, not the handler logic, served A's data.
Conclusion: the handler opted into static caching while reading cookies —
one user's export is served to every authenticated user until revalidation.
Severity from the exported data class, demonstrated with A's canary only.
```

## 9. FALSE-POSITIVE TRAPS

- **Your own session in the "leak."** Browser prefetch and shared devtools
  state make B's tab show A's data because it *is* A's session. Run actor
  tests in isolated profiles or with raw HTTP tooling and distinct cookies.
- **Public-by-design flight data.** RSC payloads include everything the
  page renders publicly; a prop that looks internal (`role: "admin"` on a
  public profile) is not a leak unless a protected value crosses. Match on
  the canary, not on field names.
- **Middleware theatre.** A path the matcher misses that returns the login
  page's RSC payload — with no protected data in it — is a routing quirk,
  not an auth bypass. The protected bytes must actually be present.
- **Stale-version claims.** CVE-2025-29927-class header bypasses are fixed
  on current lines; reporting them against a patched deployment because
  the header is *accepted* (but no longer trusted) wastes the report.
  Demonstrate the skipped check, not the accepted header.
- **CDN, not Next.js.** A shared-cache leak may be the CDN's cache key,
  not the app's. The cache-bust differential in §7 assigns the layer;
  report against the layer that is wrong.

## REPORTING CHECKLIST
- Name the disagreement: which layer (middleware, edge, RSC, cache, action) believed what, and which layer was wrong.
- Show the raw flight/RSC response when claiming a payload leak — rendered screenshots hide the bug.
- Version matters: state the Next.js version evidence (headers, chunk paths) and whether the issue survives on the current release line.
- For Server Actions, include the action id and the page it was harvested from; unauthenticated and wrong-user calls are separate evidence lines.

```
[ ] Canary fixture: A's private object, B/anonymous capture contains its
    exact bytes in the raw response (not a screenshot)
[ ] Entitled control and a negative-control route captured for the same
    route family
[ ] Cache state (HIT/MISS, cache-bust repeat) recorded for every
    cross-user claim
[ ] Layer map stated: CDN, middleware, handler, RSC, Data Cache — which
    one held the wrong belief
[ ] Sibling surfaces checked or listed untested: route handler vs page
    vs Server Action vs prefetch payload for the same object
```
