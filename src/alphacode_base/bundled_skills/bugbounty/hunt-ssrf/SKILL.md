---
name: hunt-ssrf
description: SSRF — cloud metadata, internal service access, DNS rebinding, 11 IP bypasses. Must prove internal resource access.
---

# SSRF HUNTING — 3 BULLETS MAX

**Core:** Server fetching INTERNAL URLs it shouldn't reach.

## DIFFERENTIAL
```bash
TARGET="https://target.com/fetch?url="
# Baseline: external works
curl -s "${TARGET}http://httpbin.org/ip"
# Test: cloud metadata → should FAIL
curl -s "${TARGET}http://169.254.169.254/latest/meta-data/"
# Test: localhost → should FAIL
curl -s "${TARGET}http://localhost:6379"
```

## CLOUD METADATA
```
AWS:    http://169.254.169.254/latest/meta-data/iam/security-credentials/
GCP:    http://metadata.google.internal/computeMetadata/v1/ (Header: Metadata-Flavor: Google)
Azure:  http://169.254.169.254/metadata/instance?api-version=2021-02-01 (Header: Metadata: true)
```

## IP BYPASS (11 techniques)
```
Decimal: http://2130706433    Octal: http://0177.0.0.1
Hex: http://0x7f.0x0.0x0.0x1  Short: http://127.1
IPv6: http://[::1]            Mapped: http://[::ffff:127.0.0.1]
DNS rebinding: attacker.com → 127.0.0.1
Redirect chain: external URL → 302 → internal
URL parser: http://evil.com#@internal
CNAME: attacker domain → internal hostname
Unicode: http://127。0。0。1
```

## INTERNAL FINGERPRINTING
```
Redis: localhost:6379    Elasticsearch: localhost:9200
Docker: localhost:2375   K8s: localhost:6443
Jenkins: localhost:8080  Grafana: localhost:3000
etcd: localhost:2379     Consul: localhost:8500
```

## IMPACT DEMONSTRATION (minimum sufficient)
Prove the fetch crosses the boundary, then stop. The classic sufficient proof
is a canary you control (a collaborator endpoint / your own server) plus a
short internal read that returns something non-public but harmless:

```
external URL → normal response          (baseline)
your canary host → request arrives       (proves server-side fetch)
127.0.0.1 / internal host → response differs from the generic block page
```

**Stop there.** Do not read cloud metadata, do not enumerate internal ports,
do not write to Redis/etcd, do not deploy a pod. Those are the actions that
turn an assessment into an incident. Report the blind-SSRF vs
response-returning distinction, plus whatever one benign internal read you
used, and let the owner decide the rest.

Severity = what you actually read. "Blind SSRF with egress to internal
networks" is a complete, honest finding; do not price it as if you had
exfiltrated credentials.

## FALSE POSITIVES
- DNS callback only → not sufficient on its own; need actual internal ACCESS
- Server fetches external URLs → normal behavior
- Timeout on internal → correctly filtered

## THE FOLLOW-THROUGH LADDER

SSRF hunts stall at rung 1: "the server fetched my URL" gets
recorded and the hunt moves on, leaving the class untested where it
matters. Walk the rungs in order; each rung's result decides the
next, and the ladder ends at a proof you can cite:

1. **External fetch proven.** The feature fetches an attacker-chosen
   URL at all (canary hit with the app's egress IP/UA). Without this,
   nothing below exists — record the fetch profile and move on.
2. **Boundary variants, in order:** direct internal spellings
   (`127.0.0.1`, `localhost`, `[::1]`, `0.0.0.0`) → alternate
   encodings of the same (decimal/octal/hex, `127.1`) → a DNS name
   you control resolving internal → redirect from an allowed
   external URL to internal → parser-confusion forms (`@`, `%23`).
   Stop at the first that crosses; note which validation model each
   earlier variant died against.
3. **Classify the channel:** full-read, semi-blind (status/size), or
   blind (oracle only). The channel, not the payload, decides what
   proof is available — do not promise metadata content from a blind
   channel.
4. **One benign internal read** (or one oracle answer) is the proof:
   a non-public but harmless internal response — the app's own
   health page, an internal service banner. Then stop, per the
   impact rules above. Cloud metadata *reachability* is shown by
   the directory path or instance-id field, never by pulling
   credentials.
5. **Record the dead ends too:** variants blocked, and how (denylist
   string match, resolved-IP check, redirect refusal) go in the
   coverage ledger — they are the retest map when the target changes
   its fetcher.

## INPUT INVENTORY — WHERE SERVERS FETCH

SSRF hides in features, not in parameters named `url`. Walk the app for
anything that makes the server retrieve, import, convert, or preview:

```
- URL params: ?url= ?uri= ?target= ?callback= ?image= ?file= ?feed=
- Webhooks: create/test webhook, callback URL settings, ping/test buttons
- Importers: import from URL, RSS/feed readers, OPML, avatar-by-URL,
  "fetch image", link unfurl/preview, oEmbed consumers
- Converters: URL→PDF, screenshot services, HTML→image, doc preview,
  thumbnail/resize proxies, video transcoders pulling remote media
- Integrators: SAML/OIDC metadata URL fetch, JWKS URI, XML/DTD external
  entities, SVG with external refs, server-side template includes
- Less obvious: DNS/hostname fields in "add server" settings, SMTP/FTP
  host fields (protocol smuggling adjacent), update-from-URL features
```

For each candidate, establish the fetch profile before attacking it:
does the response come back (full-read), only a status/size (semi-blind),
or nothing (blind)? Does it follow redirects? Which schemes are accepted
(http only, or file/gopher/dict/ftp too)? Timeout and size limits shape
every later step.

## ALLOWLIST VS DENYLIST — FAILURE MODES

```
Denylist (blocks 127.0.0.1, localhost, metadata IP as strings):
  fails to parser differentials, alternate encodings, DNS names that
  resolve internal, redirects, and 0.0.0.0 / [::] / shortened forms.
Allowlist (only named hosts/schemes):
  fails via open redirects ON an allowed host, URL credentials confusion
  (allowed.com@internal), subdomain takeover of an allowed name,
  wildcard matching (*.allowed.com vs allowed.com.evil.com), and
  DNS rebinding between validation and fetch (TOCTOU).
Validation-then-fetch gap:
  the checker resolves/validates one URL; the fetcher follows a redirect,
  re-resolves DNS, or parses differently. Always test the gap, not the
  checker: validate-clean URL that redirects internal is the canonical case.
```

Redirect strategy: host your own redirector. Chain depth matters — test
1 hop and 5+ hops; some stacks validate the first URL only, some cap
redirects at a number that still reaches internal targets. Also test
redirect from an *allowlisted* origin (uploaded file, open-redirect
endpoint, URL shortener the app trusts).

## URL PARSER DIFFERENTIALS

The validator and the fetcher are different parsers; feed them ambiguity:

```
http://expected.com@127.0.0.1/     credentials trick: host is after @
http://127.0.0.1%09@expected.com/  tab/whitespace confusion (inverse case)
http://expected.com%23@127.0.0.1/  fragment encoded into userinfo
0x7f000001 / 2130706433 / 0177.0.0.1 / 127.1   numeric IP spellings
http://127。0。0。1                  unicode full-stop dots
http://[0:0:0:0:0:ffff:127.0.0.1]  IPv6-mapped forms
https://expected.com%2e@127.0.0.1  encoded dot in userinfo host part
DNS: a name you control resolving to 127.0.0.1 / 10.x / 172.16.x / 192.168.x
     — and rebinding: first answer public (passes check), second internal
```

Record which parser the *fetcher* believed: the response (or your canary
logs showing which Host/URL arrived) tells you which interpretation won.

## METADATA AND INTERNAL TARGETS — DISCIPLINE

Know the endpoints (listed above) and the header requirements: GCP and
Azure metadata need headers a plain fetcher may not send — if the feature
lets you set headers (webhook custom headers, fetcher config), that
combination is the finding. AWS IMDSv2 needs a token PUT; a GET-only
fetcher that still returns IMDSv1 data proves the weaker configuration.

Per the impact rules above: the *existence* proof is a canary hit plus one
benign internal response. Do not pull real credentials from metadata to
"prove" severity — a directory listing path or the instance-id field is
sufficient evidence the boundary is crossed.

## INTERNAL PORT FINGERPRINTING

When the response doesn't come back, the side channels are the oracle:

```
- Timing: open port (fast accept/refuse) vs filtered (timeout) vs
  closed (instant RST) — calibrate against known-open and known-closed
  ports on a host you control first.
- Error strings: "connection refused" vs "timeout" vs "SSL error" vs
  HTTP banner in error text — each distinguishes service presence/type.
- Response size/status on semi-blind fetchers: internal app login page
  vs block page vs empty — build a small signature table per target.
- Scheme probes: http:// vs https:// against the same port separates
  TLS services from plain ones without reading content.
```

Keep scan volume minimal and targeted: the few ports that change the
report (metadata link-local, the app's own admin port, a known internal
service) — not a sweep of the RFC1918 space.

## BLIND CONFIRMATION — THE ORACLE

Blind SSRF lives or dies on your out-of-band oracle. The built-in
`oob` tool is the listener: `action=start` for a token
`callback_url`, embed it plus a probe label, `action=poll` for the
hit — provided the target can route back to this host (lab/LAN,
forwarded port, or operator tunnel via `public_base_url`).

```
1. Unique canary host per test (per-parameter subdomains) on infra you
   control; log DNS AND HTTP hits separately — DNS-only hits can come
   from resolvers/prefetchers, an HTTP hit with the app's UA is proof.
2. Correlate: timestamp, source IP (is it the app's egress?), User-Agent,
   and the exact path token you embedded.
3. Distinguish fetcher types: some "SSRF" callbacks are the *client*
   (mobile app, browser preview) fetching — check the source network.
4. For internal confirmation without content: make the server fetch
   canary-A only if an internal condition holds (redirect chains through
   the internal target), turning the oracle into a yes/no channel.
```

## IMPACT FRAMING

State precisely which of these you proved — they price very differently:
blind egress-only, blind with internal reachability, semi-blind (status/
size oracle into internal services), full-read of internal HTTP, metadata
reachability, or non-HTTP protocol interaction. Name the trust boundary
crossed (internet → VPC, tenant → control plane) and the one benign read
that demonstrates it. Speculative chains ("could then attack Redis…")
belong in one clearly-labelled sentence, not in the severity claim.

## FALSE-POSITIVE TRAPS

- Canary hit from a security scanner, link checker, or the browser —
  source IP/UA doesn't match the server egress → not the app fetching.
- DNS resolution proves lookup, not fetch; require the HTTP request.
- The feature fetches via a public proxy/CDN by design → the boundary
  may be the proxy's, not the origin's; test what the ORIGIN resolves.
- Redirect blocked but direct internal URL accepted (or vice versa) —
  report the exact path that worked, not "SSRF" in general.
- Timeout differences alone, uncalibrated → inconclusive, not a finding.

## REPORTING CHECKLIST

- [ ] Feature + parameter, and the fetch profile (blind/semi/full-read)
- [ ] Baseline: external fetch works; canary hit logged (IP, UA, time)
- [ ] The exact bypass class (parser, redirect, DNS, encoding) with URL
- [ ] Internal proof: one benign internal response or oracle result
- [ ] Validation model identified (allowlist/denylist/none) and its gap
- [ ] Metadata reachability stated only as far as actually demonstrated
- [ ] Impact tier named precisely; speculative chains labelled as such
- [ ] Volume kept minimal: ports/hosts probed listed in the report

## FIND THE FETCHER BEFORE THE PAYLOADS

Measured zero: probes put a URL into a search box and watched it echo
back as text — no server-side fetch surface was ever identified, so
the bypass ladder had nothing to climb. Order of work:

1. **Inventory fetch features**: webhook testers, import-from-URL,
   avatar/image-from-URL, link unfurl/preview, PDF/render-from-URL,
   feed/RSS readers, integration callbacks, `url`/`callback`/
   `redirect`/`next` parameters that the server (not the browser)
   dereferences. Check API docs and JS bundles for these names.
2. **Prove fetch with a canary you control** (oob listener) before
   any internal address: external fetch proven is rung 1; a search
   echo, a client-side redirect, or a stored string is not fetch.
3. Only with fetch proven, walk the boundary variants in the
   follow-through ladder, stopping at the first crossing.
4. No fetch feature found after the inventory = record the class
   not-applicable *with the inventory as evidence*, and rotate —
   do not spend the plateau re-aiming URLs at text fields.
