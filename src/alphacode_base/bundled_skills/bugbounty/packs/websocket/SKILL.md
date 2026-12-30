---
name: pack-websocket
description: WebSocket decision pack — prove handshake, origin, authorization, or message-boundary failures with own-account canary messages.
---

# Pack: WebSocket (decision layer)

Companion to `hunt-websocket`, which catalogs handshake and message
tricks. This pack decides which boundary failed — origin, session,
per-message authorization, or tenant/channel scoping — because
WebSocket findings are routinely misreported when those are conflated.
A socket that connects is not a finding; a message that crosses a
boundary it should not is.

## 1. Scope & safety gate

- Authorized scope, your own accounts, channels, and tenants. Canary
  messages go only to rooms/topics you created or that contain only
  your accounts.
- Never inject messages into shared/public channels to prove you can;
  create a private channel with your two accounts and prove boundary
  crossing there. If the product has no private space, proof is
  receiving your own canary through a boundary that should have
  blocked it, not broadcasting to strangers.
- No connection flooding, no oversized-frame or fragmentation abuse,
  no slow-consumer tests: availability probing is out of scope.
- Message-rate discipline: a handful of canary frames per hypothesis.
  Realtime systems fan out; your probe cost is multiplied by
  subscribers you cannot see.
- Stop conditions: a probe delivers another user's data (stop
  reading, record metadata only, disconnect, disclose), or a canary
  reaches an audience beyond your accounts.

## 2. Threat model & invariant

WebSocket connections begin as an HTTP upgrade (handshake) carrying
cookies and an Origin header, then become a long-lived bidirectional
channel where each message is an action. Authorization can fail at
four distinct layers:

| Layer | Invariant |
|---|---|
| Handshake origin | Cross-site pages cannot open an authenticated socket (Origin validated; CSRF-equivalent for sockets) |
| Handshake auth | Unauthenticated or wrong-tenant sessions cannot upgrade to privileged channels |
| Subscription scoping | A connection can only join channels/rooms/topics its account is entitled to |
| Per-message authorization | Each action message is authorized for that account, object, and state — not merely "connected, therefore trusted" |

Plus lifecycle invariants: session revocation/logout and permission
changes take effect on live sockets within a bounded time; tokens in
URLs do not leak into logs/history; message size/rate limits exist
(noted, not stress-tested).

The classic failure is authorizing the handshake once and trusting
every subsequent message — including messages naming other users'
objects, admin actions, or channels never joined.

## 3. Surface inventory

Map the realtime surface before connecting adversarially:

- Endpoints and subprotocols; how auth travels (cookie, token in
  query, first-message auth frame, header).
- Channel/topic naming scheme: predictable ids, tenant prefixes,
  user-specific channels (`user:<id>` shapes), admin/ops channels.
- Message catalog: subscribe/unsubscribe, chat, presence, typing,
  notifications, collaborative edits, game/trading actions, admin
  commands — from client bundle and your own traffic.
- Which messages mutate state vs merely broadcast; which name an
  object id (the per-message authorization question).
- Fallbacks: long-polling/SSE twins of the same channels, which may
  enforce differently.
- Lifecycle behavior: what happens on logout, password change, role
  removal, token expiry — observed with your own sessions.

Set up the test rig: accounts A and B (different tenants/roles where
relevant), a private channel containing A only, canary strings unique
per experiment, and a record of normal message flow as baseline.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** A connects, joins its channel, exchanges
   canary messages; B does the same in B's space. Capture handshake
   request/response and message shapes.
2. **Unauthenticated handshake.** No credentials: upgrade must fail
   or yield a socket that can do nothing. A connected-but-powerless
   socket is a control; a socket that receives channel data is not.
3. **Cross-origin handshake (CSWSH).** From an attacker origin you
   control, open a socket with A's cookies riding along. If it
   upgrades and can act/read as A, origin validation failed — the
   socket equivalent of CSRF, judged by what the socket can then do.
4. **Subscription scoping.** As B, subscribe to A's private channel
   by name/id. Success is proven by receiving A's canary, sent after
   B joins. Also try user-channel naming for A's id.
5. **Per-message authorization.** As B, send action messages naming
   A's objects (edit, delete, react, transfer — mildest reversible
   action available) without joining A's channel. State read-back as
   A decides. Sending is not proof; effect is.
6. **Role-boundary messages.** As a low-privilege account, send the
   message shapes observed from a higher-privilege account you also
   control (admin action canary in your own tenant). Effect in your
   tenant proves the boundary failure without touching others.
7. **Identity confusion in messages.** Messages carrying sender/user
   fields: set them to B's id while authenticated as A (and vice
   versa) in your private channel; check attribution read-back.
   Server must derive identity from the session, never the frame.
8. **Lifecycle revocation.** With A's socket live: log out / revoke
   session / remove channel membership from another session, then
   send/receive canaries. Continued full function past a bounded
   window is a finding; note the window actually observed.
9. **Token placement.** If auth tokens ride in the socket URL, note
   log/history exposure as a hardening item; do not go hunting logs
   you are not authorized to read.

Decision rule: each layer gets its own verdict. Confirmed requires
effect read-back (canary received across boundary, or state changed),
not merely an accepted frame or a 101 response.

### Edge cases that change the verdict

- **First-message auth race:** messages sent before the auth frame
  completes being processed under a default identity; canary action
  frame raced against auth on your connection decides.
- **Subscription replay on reconnect:** reconnect resubscribing to
  channels whose membership was revoked meanwhile; membership
  removal between disconnect and reconnect is the experiment.
- **Binary vs text frame divergence:** authorization applied to JSON
  text frames but not binary/protobuf twins; same canary action in
  both encodings, own channel.
- **Topic wildcard subscriptions:** wildcard patterns matching your
  other account's private channel namespace; pattern breadth is the
  finding, canary receipt the proof.
- **Presence channel leakage:** presence topics revealing your other
  tenant's user activity metadata; metadata class stated precisely.
- **HTTP fallback long-poll:** polling endpoints accepting channel
  names the socket rejects; same subscribe probe over HTTP.

- **Admin/ops broadcast topics:** subscribe attempts to ops-shaped
  topics in your tenant; receipt of your own canary broadcast is
  the boundary evidence, never real ops traffic.
- **Message size/rate policy:** limits noted from documentation or
  gentle single-frame behavior; never stress-tested.
- **Origin check on fallback transport:** polling twins may skip the
  Origin validation the socket enforces; cross-origin poll with
  your cookies decides.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are frames carrying canaries; families differ by boundary.

- **Cross-origin upgrade canary:** socket opened from your attacker
  origin, then a read/action canary as the victim account (yours).
- **Foreign-channel subscribe:** join frame naming your other
  account's private channel; canary sent by owner after join.
- **Foreign-object action frame:** mildest reversible action naming
  your other account's object id.
- **Privileged-action frame:** admin-shaped message from a
  low-privilege session, canary effect inside your own tenant.
- **Identity-field spoof frame:** sender fields set to your other
  account; attribution read-back.
- **Post-revocation canary:** send/receive attempts after logout or
  membership removal, timestamped.
- **Unauthenticated action frame:** action messages on a socket
  upgraded without credentials.

Out of bounds: flooding, malformed-frame fuzzing against shared
infrastructure, message injection into others' channels, and
presence/typing spoofing against real users.

## 6. Proof packet

- Rig description: accounts, roles/tenants, private channel setup.
- Baseline handshake and message flow.
- Per-layer verdicts with the exact frames sent and canary effects
  read back, timestamped.
- For CSWSH: attacker origin, cookies that rode along, what the
  socket could read/do as the victim account.
- Lifecycle timings if revocation is claimed (revoked at T, canary
  still delivered at T+n).
- Explicit non-actions: no shared channels touched, no other users'
  data read beyond metadata if encountered, connections closed.

## 7. False-positive guards

- **101 Switching Protocols is not impact.** Many servers upgrade
  then authorize per message; judge by effect.
- **Public channels are public.** Receiving a genuinely public feed
  unauthenticated is design, not disclosure; check product intent.
- **Echo vs broadcast:** your canary returning to your own socket is
  not proof others received it; read back from the second account.
- **Client-side hiding:** UI not showing a channel while the server
  correctly rejects subscription is a control working.
- **Presence metadata** (online status, typing) visible by design in
  shared spaces is low/info unless it crosses tenant boundaries.
- **Token-in-URL alone** is hardening unless leakage to a third party
  is evidenced; do not inflate.
- **Reconnect resync** delivering your own missed messages after
  re-auth is correct behavior, not revocation failure.

## 8. Severity & impact calibration

- **Critical:** cross-tenant subscription or per-message actions on
  others' objects, CSWSH yielding full read/action as victim,
  privileged actions from low-privilege sockets.
- **High:** private-channel read across accounts within a tenant,
  identity spoofing with attribution consequences, revocation failure
  preserving full access.
- **Medium:** metadata/presence leakage across boundaries, CSWSH
  limited to low-sensitivity actions, delayed revocation with partial
  function.
- **Low:** token-in-URL, unauthenticated powerless socket, public-by-
  design data misread as private.
- Calibrate on the most sensitive channel/action class reachable,
  evidenced by your rig; do not assume admin channels exist because
  naming suggests them — subscribe attempts to your own tenant's
  admin-shaped channel are the evidence.

## 9. Chaining

- **CSWSH → CSRF-equivalent actions:** socket actions that mutate
  state inherit CSRF severity logic; cross-reference `pack-csrf`.
- **Subscription leak → data exposure:** private channel contents
  (messages, trades, edits) as the impact; volume argued, not
  harvested.
- **Identity spoof → stored content:** spoofed-attribution messages
  persisting in history; read-back after reconnect is the proof.
- **Revocation failure + session theft:** stolen session value
  extended by live sockets; hand session specifics to `pack-session`.
- **Fallback transport divergence:** polling twin enforcing less than
  the socket (or vice versa); report the weaker twin as the boundary.

## 10. Remediation & retest verification

Expected fixes: Origin validation on upgrade; auth before upgrade or
first-frame auth with timeout; server-side subscription authorization
per channel; per-message authorization deriving identity from the
session; revocation propagation to live sockets; tokens in headers/
first frame rather than URLs.

Retest protocol:

1. Baseline flow still works for both accounts.
2. Cross-origin upgrade rejected or powerless.
3. Foreign-channel subscribe rejected; owner's canary not received.
4. Foreign-object and privileged action frames rejected with no
   state change on read-back.
5. Revocation test repeated with timings.
6. Fallback transport spot-checked for the same boundaries.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-origin-failure` | CSWSH socket acted/read as victim | Attacker-origin proof packet |
| `confirmed-subscription-escape` | Joined foreign private channel | Canary received across boundary |
| `confirmed-message-authz-failure` | Action on foreign object took effect | State read-back |
| `confirmed-revocation-failure` | Live socket kept function post-revoke | Timestamped canaries |
| `handshake-only-trust` | Upgrade authorized, messages unchecked (argued) | Message catalog + negatives pending |
| `boundaries-hold` | All layers rejected cross-boundary probes | Per-layer negatives |
| `public-by-design` | Channel intended public | Product evidence |
| `untested` | Endpoint/channel inventoried, no probes | — |

Close the class when every endpoint has per-layer states; a single
"websocket tested" line is not coverage.
