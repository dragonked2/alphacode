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
- `gateway.rs` — Noise-XX WebSocket client, protobuf framing, chunk reassembly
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
| Token streaming | **No** — the gateway returns completed replies only |
| Native tool calling | **No** — tools execute on the Muse side |
| System prompt override | **No** — the agent persona lives on the VM |
| Model list / context size / pricing | **Not exposed** — the API publishes none |

Alphacode never interprets Muse prose as a local command. Every local action
still runs through Alphacode's own tools, permissions and policies, and is not
available to the Muse provider path.

## Selection

```text
alphacode login --provider muse     # import the account session
/provider muse                      # or: --provider muse
```

## Limitations and operations

- The reply is polled from `chat.history`; the wait is bounded (default 300 s).
- A `message.assistant` event only counts as the reply when it is newer than the
  send baseline, has an empty `reply_to_message_id` (proactive pushes are
  self-referential) and carries `status: "completed"` (streaming text is
  truncated).
- If the personal VM is restarting, `/api/session` reports it as unavailable —
  this is surfaced as a retryable error, not an auth failure.
- Cross-process session sharing is not implemented: each Alphacode process opens
  its own gateway connection.
- Browser capture requires the Alphacode browser bridge and a running Firefox;
  the session export path is the fallback.