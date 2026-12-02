# Muse.ai provider

Muse.ai is a **stateful personal agent**, not a model inference endpoint. It keeps
its own conversation, memory and tooling on the user's VM, and Alphacode reaches
it over an encrypted gateway instead of a `/v1/chat/completions` API.

Alphacode implements the Muse transport **natively in Rust** — no `muse-cli`, no
Python, no Node, and no browser automation at run time.

## Authentication

Muse has **no OAuth**. The web app authenticates with a cookie (`hatch_sess`) and
the API mints short-lived tokens from it. Alphacode therefore imports the
*account session* the user already has:

1. Sign in once at <https://muse.ai/> in Firefox.
2. `alphacode login --provider muse`
3. Alphacode reads the `muse.ai` cookies through its browser bridge (HttpOnly
   cookies included — `hatch_sess` is invisible to `document.cookie`), then
   validates them against the live API before storing anything:
   `POST /api/auth/check` (access token), `GET /api/session` (VM id) and
   `POST /api/hatch/token` (gateway token).
4. On success the cookie is saved to Alphacode's protected config directory
   (`muse_session.json`, owner-only permissions).

If no signed-in session is visible, the command says so and offers a session
export import instead. Accepted export forms, all parsed by
`alphacode_muse::auth::normalize_cookie_header`:

- a raw cookie header line (`hatch_sess=...; other=...`),
- a JSON object (`{"hatch_sess": "..."}` or `{"cookies": {...}}`),
- a Netscape cookie jar (only `muse.ai` / `.muse.ai` rows are read).

A session without a Muse session cookie is rejected, and a failed validation
never replaces a working stored session.

Muse's API rejects requests that omit the `Sec-Fetch-*` browser headers with
`403 Forbidden`; Alphacode sends them on every auth call.

No Muse secret is ever logged, placed in model context, or sent anywhere except
`muse.ai`.

## Transport

```
HTTPS  cookies -> POST /api/auth/check    -> access token
                  POST /api/hatch/token   -> gateway token
                  GET  /api/session       -> VM id
WSS    wss://hatch.metaaivm.com/v1/noise?vm_id=..&auth_token=..
       Noise_XX_25519_AESGCM_SHA256, empty handshake payloads
       protobuf NoiseTransportFrame -> Noise transport -> ServiceRequest
```

Implementation: `src/alphacode_muse/`
- `auth.rs` — cookie parsing, validation, protected storage
- `gateway.rs` — Noise-XX WebSocket client, protobuf framing, outbound chunking
  and chunk reassembly, realtime `chat.subscribe` streaming (a string-aware
  brace-depth splitter for concatenated JSON events) and the sentinel-service
  approval/permission calls. One Noise message carries at most 65519 plaintext
  bytes, so a larger request is split into `NoiseTransportFrame`s sharing a
  `chunk_id` (`total_chunks` > 1) and sent in index order.
- `noise.rs` — Noise crypto resolver (Ring for SHA-256/AES-GCM/RNG, a patched
  Curve25519 implementation for X25519) so the handshake does not depend on
  `protoc`, a Python runtime, or a native CLI
- `proto.rs` — hand-written `prost` messages, so no `prost-build`/`protoc` step
  is required to build Alphacode
- `login.rs` — browser session capture, export import, validation

The provider adapter is `src/alphacode_provider_muse/mod.rs`.

## Supported capabilities

| Capability | Status |
|---|---|
| Send a message, receive the reply | Yes |
| Dedicated remote side chat per conversation | Yes |
| Resume a remote session id | Yes |
| Alphacode's local tools (read/edit/bash/...) | Yes, via the marked-JSON bridge below |
| Token streaming | **Yes** - `chat.subscribe` streams `delta.text_append` / `delta.tool_*` / `delta.message_done` |
| In-chat approval auto-decision | **Yes** - pending Muse approvals are allowed once while a turn is live |
| Native function calling | **No** - Muse has no tool-call wire format |
| System prompt | Sent when the side chat is created; re-stated once on a resumed chat |
| Model list / context size / pricing | **Not exposed** - the API publishes none |

### Realtime streaming

The reply is read from a `chat.subscribe` subscription opened on the same
gateway stream that carries the user turn:

- `delta.text_append` carries incremental text;
- `delta.tool_start` / `delta.tool_done` report the agent's own tool activity
  (surfaced as a status line, not as an Alphacode tool call);
- `delta.message_done` carries the terminal status and the full text.

The subscription payload is a sequence of concatenated JSON objects that a
single body chunk may split or batch; a brace-depth splitter (string-aware)
reassembles them before parsing. The provider can use final text from
`delta.message_done` or a completed assistant snapshot to fill in missing
deltas. It waits for a usable snapshot after an empty completion event and
reports a Muse-specific error if the stream closes first. The `chat.history`
polling path remains available to non-streaming callers.

### In-chat approvals

Muse's connector and tool calls (GitHub, mail, payments, ...) can raise an
egress approval. While a turn is live, Alphacode polls `GET /approvals` on the
`sentinel` service and answers each pending approval with `allow_once` at
`POST /approvals/{id}/decide`, so the agent keeps working instead of parking on
a browser prompt. A durable Muse policy rule still gates every action: `allow_once`
does not widen it, and a rule set to deny is honoured.

### How local tools work

Muse cannot emit native tool calls, so Alphacode asks for one explicitly marked
block:

```text
ALPHACODE_TOOL
{"name": "bash", "input": {"command": "ls"}}
END_ALPHACODE_TOOL
```

Alphacode then:

1. accepts the request **only** from that marked block - a JSON object appearing
   in ordinary prose is never executed;
2. validates the tool name against its own registry;
3. runs it under its own permission and execution policies;
4. sends the result back to Muse as the next turn.

Muse never executes anything on the local machine itself.

## Selection

```text
alphacode login --provider muse     # capture the signed-in browser session
/provider muse                      # or: --provider muse
```

Selecting the provider makes **Muse Assistant** the current model, so it appears
at the top of `/model`.

## Limitations and operations

- The reply streams from a `chat.subscribe` subscription; the wait is bounded
  (default 300 s). A subscription that ends without a terminal event emits an
  explicit error, so a turn is never silently truncated.
- Auto-approval answers pending approvals with `allow_once`. It never edits a
  durable rule; to require a human click, set the relevant Muse permission to
  `ask` in Muse settings, or leave the VM's approval surface unattended.
- A `message.assistant` event (the fallback path) only counts as the reply when
  it is newer than the send baseline, has an empty `reply_to_message_id`
  (proactive pushes are self-referential) and carries `status: "completed"`.
- If the personal VM is restarting, `/api/session` reports it as unavailable —
  this is surfaced as a retryable error, not an auth failure.
- Cross-process session sharing is not implemented: each Alphacode process opens
  its own gateway connection.
- Browser capture requires the Alphacode browser bridge and a running Firefox;
  the session export path is the fallback.
