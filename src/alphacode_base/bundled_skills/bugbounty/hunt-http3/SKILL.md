---
name: hunt-http3
description: HTTP/3 and QUIC hunting — Alt-Svc and UDP attack-surface discovery, version negotiation abuse, H3/H2/H1 parser differentials and smuggling, QPACK state attacks, 0-RTT replay, connection migration abuse, downgrade paths, and QUIC flood boundaries under program rules. Pairs with hunt-desync, hunt-cache-poisoning, hunt-ssrf.
triggers:
  - Alt-Svc header advertising h3
  - UDP/443 reachable or QUIC versions offered in version negotiation
  - CDN or load balancer terminating HTTP/3 in front of an HTTP/1.1 or HTTP/2 origin
  - 0-RTT / early data accepted (TLS 1.3 early_data or QUIC 0-RTT)
  - Findings that reproduce over TCP but not UDP, or vice versa
---

# HTTP/3 & QUIC — Advanced Guide

**Core:** HTTP/3 replaces the transport underneath the same HTTP semantics. The bugs live in the seams: a CDN terminates QUIC and re-originates TCP, two stacks parse the "same" request differently, connection state survives across source addresses by design, and early data is replayable by design. Every H3 finding is a differential — between protocol versions, between front-end and origin, or between what the spec allows and what the implementation assumed. Hunt the differentials, prove them with controls, and never confuse "UDP behaves differently" with "UDP is broken."

## 1. DISCOVERING THE QUIC ATTACK SURFACE

- **Alt-Svc is the map.** Fetch key pages over HTTP/1.1 and HTTP/2 and record `Alt-Svc: h3=":443"; ma=86400` (and any `h3-29`/draft or alternate-port variants). An advertised port other than 443, multiple authorities, or an Alt-Svc pointing at a different host are all surface: the H3 endpoint may be a different, less-hardened stack than the TCP one.
- **Confirm UDP reachability yourself.** Alt-Svc is a claim, not a fact. Complete a real QUIC handshake (curl built with HTTP/3, `quiche-client`, or a browser with H3 enabled) and record the negotiated version (v1 `0x00000001`, v2 `0x6b3343cf`, or draft versions) and the ALPN (`h3`, `h3-29`). Targets that advertise but never answer UDP are a (minor) configuration finding at most.
- **Version negotiation is observable surface.** Send an Initial packet with an unsupported version and capture the server's Version Negotiation packet: the list of versions it offers reveals draft/experimental stacks still enabled in production. Draft versions (h3-27 through h3-32 era code) carry draft-era parser bugs and are frequently forgotten after the RFC version shipped.
- **Map the termination topology.** Determine where QUIC ends: CDN edge → H2/TCP origin, QUIC-aware load balancer → H1 origin, or native H3 origin. Response headers, error pages, and timing differ per hop. Every smuggling and differential test below depends on knowing which two parsers you are comparing.
- **Check the forgotten UDP services on the same host** only within scope: QUIC is UDP/443 by convention, but test the advertised port from Alt-Svc, not a UDP port scan — most programs do not authorize broad UDP scanning.

## 2. PARSER DIFFERENTIALS AND REQUEST SMUGGLING (H3 ↔ H2 ↔ H1)

The classic desync model applies with new parsers (pair with `hunt-desync`):

- **Header translation seams.** The edge accepts an H3 request and re-originates it as H2 or H1. Test headers that are legal in one version and meaningful in another: `Content-Length` sent over H3 (forbidden by spec — H3 uses stream framing; some translators resurrect it as a real CL header on the origin request, creating a CL-vs-framing desync), `Transfer-Encoding` in H3 pseudo-traffic, and connection-specific headers (`Connection`, `Keep-Alive`, `Proxy-Connection`) that H3 forbids but a translator may forward verbatim to an H1 origin that honours them.
- **Pseudo-header differentials.** Duplicate or reordered `:path`, `:method`, `:authority` fields; `:authority` vs the `Host` the translator synthesizes; empty or whitespace-padded values that the H3 stack trims and the origin does not (or the reverse). An authority mismatch between what the edge routed on and what the origin logged/served is virtual-host confusion.
- **Path and framing edge cases.** `:path` containing `#`, `?` splitting differences, absolute-form vs origin-form reconstruction, and requests where the H3 stream ends (FIN) at a different byte boundary than the translated origin request — the H3 analogue of CL.TE: the front-end considers the request complete, the origin waits for more (or vice versa), and the leftover becomes the next request's prefix on a reused origin connection.
- **Stream-level abuse.** Rapid stream open/reset churn (see §7 for the DoS boundary), streams held half-open to pin origin connections, and `HEADERS` frames split across `CONTINUATION`-equivalents — H3 has no CONTINUATION, but QPACK-encoded blocks fragmented across frames stress decoder assumptions differently per stack.
- **Prove it like a desync, not like a hunch.** Use the two-request poisoning method from `hunt-desync`: a differential is only a finding when a second, victim-shaped request (your own second session) is demonstrably affected, or a timing differential is repeatable and control-matched. A lone 400/200 disagreement between versions is a parser note, not smuggling.

## 3. QPACK ISSUES

QPACK is HPACK with blocking-avoidance machinery, and the machinery is the surface:

- **Dynamic table state confusion.** QPACK's encoder/decoder streams and the "known received count" accounting are stateful across the connection. Malformed or racing encoder-stream instructions (duplicate entries, evictions referenced by in-flight header blocks) crash or desynchronize some decoders — a connection-level error is a client DoS note; a *request* processed with another request's header values after desync would be the serious version, and needs rigorous proof.
- **Blocked-stream accounting.** Header blocks that reference not-yet-arrived dynamic table entries must wait. Implementations that proceed with a wrong (zeroed/guessed) table state can serve a request under another request's headers — test with high encoder-stream latency and many concurrent streams, comparing served identity per stream.
- **Limits differentials.** `QPACK_MAX_TABLE_CAPACITY` and `QPACK_BLOCKED_STREAMS` settings differ between edge and origin libraries. Oversized header blocks accepted by one stack and rejected (or truncated) by the translator can split one logical request into two origin requests — feed into the §2 method.
- **Compression bombs.** Highly compressible multi-megabyte header values are a resource test, not a finding to demonstrate at scale: agree a bounded size with the program rules first, or report the missing limit from settings evidence without firing the large payload.

## 4. 0-RTT REPLAY

QUIC 0-RTT (like TLS 1.3 early data) is replayable *by design* — the finding is an application that performs non-idempotent work in it:

- **Detect acceptance.** Establish whether the server accepts early data: resume a session and send the request in 0-RTT; confirm from server behaviour (response before handshake completion, `early_data` acceptance indicators, or timing) rather than assuming the client's offer was honoured. Rejected 0-RTT that falls back to 1-RTT is correct behaviour, not a bug.
- **Replay the right requests.** Capture your own 0-RTT flight for a state-changing request on your own fixture (transfer, vote, redeem, follow, password-adjacent actions) and replay the identical bytes in a fresh connection. Success = the effect happened twice. GETs and idempotent reads replaying is spec behaviour — do not report it.
- **Anti-replay window checks.** Servers should use single-use tickets / strike registers within the ticket lifetime. Replay immediately, after minutes, and from a different source IP: acceptance across all three shows no anti-replay state at all.
- **Cross-service replay.** A ticket issued by one host in an anycast/CDN fleet accepted with early data by another is normal; the same early data accepted for a *different application's* non-idempotent endpoint behind the same terminator is the boundary failure worth reporting.

## 5. CONNECTION MIGRATION ABUSE

QUIC connections survive source-address changes via connection IDs — a feature NATs need and attackers probe:

- **Path validation gaps.** After migration, a server must validate the new path (PATH_CHALLENGE/PATH_RESPONSE) before sending substantial data to it. Test: migrate your connection to a new source address and observe whether the server floods responses to the unvalidated address beyond the anti-amplification limit (3× bytes received). Excess = the server can be aimed at a victim address.
- **Connection ID linkage and hijack attempts.** Connection IDs are not authentication. With your own two connections, test whether packets bearing connection A's IDs but connection B's keys/address are ever accepted or cause state confusion — acceptance indicates broken CID routing in a load balancer (some LBs route purely by CID, and CID collision/reuse across backends has mixed tenants' streams).
- **Load-balancer CID routing.** Fleets that route QUIC by connection ID without cryptographic binding can be probed for cross-tenant confusion using only your own two accounts' connections: if your migrated connection lands on a backend that serves the other tenant's session state, that is the finding — demonstrated strictly between your own fixtures.
- **NAT rebinding vs attack.** Some "migration" behaviour is ordinary NAT rebinding handled correctly. The control is §8's: same test from a stable address must behave normally, and the anomaly must be reproducible on demand.

## 6. DOWNGRADE ATTACKS

- **Alt-Svc stripping / blocking.** If an attacker (or a broken middlebox) blocks UDP, clients fall back to TCP — that is availability design, not a finding. It becomes one when the TCP fallback path is *weaker in a security control*: HSTS or auth controls enforced on the H3 stack but absent on the legacy stack, or the reverse. Compare the two stacks' security behaviour control-by-control.
- **Version downgrade.** If version negotiation can be steered (by an on-path attacker model the program accepts, or by server config) to a draft version with known parser flaws, and the server still offers that draft, the offer itself is the reportable misconfiguration — pair it with §1's negotiation capture as evidence.
- **ALPN / protocol confusion at the terminator.** An endpoint that accepts both `h3` and a non-HTTP ALPN on the same UDP port, or a translator that falls back to treating H3 streams as raw TCP to the origin, collapses protocol boundaries — test what the same port does with a deliberately wrong ALPN from your own client.

## 7. QUIC FLOOD / DoS — BOUNDARIES AND PROGRAM-RULES CAUTION

**Read the program's DoS policy before any test in this section. Many programs exclude DoS outright or require pre-approval; an unauthorized flood is a rules violation even when the target is fragile.**

- **Amplification measurement, not exploitation.** The anti-amplification limit (a server may send at most 3× the bytes it received before address validation) is testable with a handful of packets from your own address: send one Initial from a fresh address, measure response bytes. Report the ratio; never spoof a victim address.
- **Handshake/resource churn.** Retry/Token bypasses, Initial floods, and stream-reset churn (the HTTP/3 "rapid reset" pattern: open stream, immediate reset, repeat) exhaust server state — demonstrate susceptibility with a *small, bounded* count that shows absent rate limiting in response behaviour, then stop and extrapolate in writing. Do not run the count that actually degrades the service.
- **Version negotiation abuse.** VN packets are unauthenticated and cheap; a server that does expensive work before VN/Retry is a design note. Servers must also never send VN in response to a VN — loops here are implementation bugs provable with two packets.
- Stay inside the agreed request budget, keep all flood-adjacent tests on your own connections and fixtures, and record the exact packet/request counts in the report so the program can see the test was bounded.

## 8. FIXTURES AND CONTROLS

- **Dual-stack baseline.** For every test, capture the same request over H1 or H2 (TCP) and over H3 (UDP) from the same account, minutes apart: status, body hash, and the canary value. The differential *is* the experiment; without the TCP control there is nothing to compare.
- **Two own accounts with canary objects**, as in `hunt-idor`: cross-user or cross-tenant claims (CID routing, QPACK desync, cache effects) are proven by the other account's canary appearing, never by status codes.
- **A known-good H3 client and a raw one.** A mainstream client (browser/curl-H3) establishes that the service works normally; a raw QUIC client (quiche/aioquic scripts) sends the malformed variants. If the mainstream client also fails, you are testing a broken deployment, not a vulnerability.
- **Server-identity evidence.** Record negotiated QUIC version, ALPN, Alt-Svc source header, and any server/version headers per stack, so the report can name which implementation each side of the differential ran.
- **Negative control.** Repeat the key test against a path or host on the same target that does *not* traverse the translator (direct-origin or TCP-only route) and show the anomaly disappears — isolating the seam as the cause.

## 9. FALSE-POSITIVE TRAPS

- **"H3 behaves differently" is not a finding.** Different error pages, header order, or connection errors between stacks are cosmetic until a security control, an identity, or another user's data crosses.
- **Client-side 0-RTT theatre.** Your client offered early data and the server silently rejected it and waited for 1-RTT. Confirm server-side acceptance before writing a replay section.
- **CDN defaults mistaken for origin bugs.** The differential may be the CDN's documented translation behaviour, present for every customer. Report against the layer the program actually owns and can fix, and say which layer you proved.
- **Middlebox interference.** Corporate proxies, antivirus, and some ISPs block or mangle UDP/443, manufacturing "the target is broken over QUIC" results. Reproduce from a clean network path before claiming server behaviour.
- **One-off timing.** QUIC timing varies with congestion control and UDP jitter far more than TCP. Timing-based smuggling claims need repeated, control-matched samples, not a single slow response.
- **Draft-version noise.** Your raw client negotiating a draft version the *client* proposed is not the server offering it — the Version Negotiation capture (§1) is the evidence that counts.

## REPORTING CHECKLIST

```
[ ] Alt-Svc evidence and confirmed live QUIC handshake: negotiated
    version, ALPN, and the H3 endpoint's identity vs the TCP one
[ ] Termination topology stated (where QUIC ends, what the origin
    speaks) with the headers/observations that prove it
[ ] Every claim is a differential: H3 result shown next to the matched
    TCP control, same account, same fixture, same canary
[ ] Smuggling claims proven with a second affected request (own second
    session) or repeatable control-matched timing — never a lone 400
[ ] 0-RTT claims show server-side acceptance plus a duplicated
    non-idempotent effect on an own fixture; idempotent replays excluded
[ ] Migration/amplification claims state byte ratios and packet counts;
    all flood-adjacent tests bounded, counted, and within program rules
[ ] QPACK claims identify the state confusion observed (wrong headers
    served / decoder desync), not merely a connection error
[ ] Downgrade claims name the weaker control on the fallback path
[ ] Negative control (non-translator path) captured; middlebox and
    client-artefact explanations ruled out
[ ] Fix stated per layer: translator header policy, 0-RTT application
    gating, anti-amplification enforcement, draft versions disabled
```
