---
name: hunt-passkeys
description: Passkey / WebAuthn / FIDO2 hunting — attestation and assertion verification flaws, credential registration races, challenge reuse, origin/RP-ID confusion, downgrade to password/OTP, resident-key account takeover. Pairs with hunt-auth-bypass, hunt-account-recovery, hunt-mfa.
---

# PASSKEYS / WEBAUTHN — Advanced Guide

**Core:** A passkey login is only as strong as the server's verification of four things: the *challenge* (fresh, single-use, bound to this session), the *origin/RP-ID* (exactly the relying party's domain), the *credential* (public key registered to *this* account, signature counter sane), and the *ceremony binding* (the account that started the ceremony is the account that gets logged in). Every WebAuthn bug in the wild is one of those four checks missing, lax, or applied to the wrong object.

## 0. MAP THE CEREMONY FIRST

```
Registration:  POST /webauthn/register/options  -> {challenge, rp.id, user.id, excludeCredentials}
               navigator.credentials.create()    -> attestation response
               POST /webauthn/register/verify    -> server stores credentialId + public key
Authentication: POST /webauthn/auth/options     -> {challenge, allowCredentials}
               navigator.credentials.get()       -> assertion (signed challenge)
               POST /webauthn/auth/verify        -> session issued
```
Record for each step: where the challenge is stored (cookie? server session? returned to client and trusted back?), its TTL, and whether the verify endpoint re-derives the account from the session or trusts a client-supplied `userId`/`email` in the verify body. That last pattern is the #1 ATO primitive in this class.

## 1. CHALLENGE ATTACKS

- **Reuse:** capture a valid assertion, replay the identical verify request in a fresh session. Challenge must be consumed on first use — replay acceptance = login as that user from any captured response (HAR files, logs, XSS exfil all become permanent credentials).
- **Cross-session transplant:** start ceremony in session A, finish it in session B (different browser/account). If the challenge is returned to the client and echoed back instead of being bound server-side to the initiating session, transplant works.
- **Predictability/entropy:** collect 20+ challenges for your own accounts. Check length (<16 bytes is brute-forceable online if verify is unthrottled), sequential/timestamp structure, and reuse across users.
- **No expiry:** finish a ceremony 10+ minutes after options were issued. Long-lived challenges widen every replay window.
- **Verify-endpoint throttling:** the assertion verify endpoint must be rate-limited like a password login; an unthrottled verify + short challenge = online guessing.

## 2. ORIGIN / RP-ID CONFUSION

- Assertion signed for `rpId = "target.com"` must be rejected when the page origin is a subdomain the attacker can control content on (`dev.target.com`, `*.target.com` UGC hosts) *if* the server accepts any origin ending in the RP domain instead of an exact allowlist.
- Check `clientDataJSON.origin` validation: servers that only verify the signature over `authenticatorData` but never parse `clientDataJSON` accept assertions minted on phishing/lookalike RP configurations and cross-protocol relays.
- RP-ID downgrade: does registration accept a client-suggested `rp.id` in options? A verify flow that trusts the client-supplied rpId in the response body defeats the domain binding entirely.
- Related-origin requests (`.well-known/webauthn`): if the target publishes related origins, test whether an attacker-controlled origin was or can be added, and whether origins beyond the spec's label limit are honored.

## 3. REGISTRATION / CREDENTIAL-LIFECYCLE ATTACKS

- **Registration without re-auth:** adding a passkey is a credential change. If a session (e.g. a stolen or low-assurance one, or one mid-recovery) can register a passkey *without* fresh password/MFA proof, that is persistent ATO — register your key on the victim session, then log in forever. Test from: fresh login, aged session (24h+), post-password-reset session, post-email-change session.
- **Registration race / overwrite:** two concurrent register-verify calls with the same challenge; and registering a credential whose `credentialId` already belongs to another account (collision must be rejected, never reassigned).
- **excludeCredentials ignored:** registering a second credential with the same authenticator must not silently replace the first account's key on shared devices.
- **Credential deletion/revocation:** deleting your last passkey, or an admin/support flow removing credentials, must require re-auth; check deleted credentialIds are actually rejected at auth (revocation lag = window).
- **User-handle confusion:** registration options embed `user.id` (the WebAuthn user handle). If verify maps the credential to the account by a client-editable user handle instead of the server session, you can bind your authenticator to a victim account.

## 4. ASSERTION VERIFICATION FLAWS

- **Signature counter:** clone detection relies on the sign-count. Servers that ignore counter regression accept cloned authenticators silently — report as defense-in-depth only unless chained with a clone.
- **Attestation trust:** `attestation: "direct"` accepted with self-signed/none attestation lets software authenticators mint credentials at scale (bot/farm abuse, and breaks "hardware-backed" claims some programs pay for).
- **Algorithm confusion:** offer assertions signed with an algorithm outside the server's published `pubKeyCredParams` (e.g. RS256 when only ES256 listed); lax libraries verify whatever the authenticator chose.
- **UV/UP flags:** for step-up flows ("passkey required for payout"), check the server enforces `userVerification` — an assertion with UV=0 (presence only) must not satisfy a UV-required policy.
- **allowCredentials bypass:** authentication options issued for account A must not accept a credential registered to account B, even when both are on the same authenticator.

## 5. DOWNGRADE & FLOW ATTACKS

- **Fallback downgrade:** if passkey login fails, does the flow fall back to password-only or OTP-only *without* the risk checks the passkey path had (device fingerprint, geo, throttling)? The weakest enrolled factor is the real security level.
- **Ceremony mixing:** start a *registration* ceremony, submit the response to the *authentication* verify endpoint (and vice versa). Shared challenge stores make type confusion possible.
- **Pre-auth ceremony fixation:** options endpoints called pre-login that set account-identifying cookies/state an attacker can fixate in a victim's browser (login CSRF with passkeys).
- **Account-recovery ordering:** recovery that resets password must not leave old passkeys valid if the program's model says credentials rotate on recovery — and adding a passkey during recovery without MFA is §3 again. Pair with `hunt-account-recovery`.

## REPORTING CHECKLIST
- Name the exact check that failed: challenge, origin/RP-ID, credential binding, or ceremony binding.
- Demonstrate with two owned accounts (attacker key ends up authenticating as victim, or victim's captured assertion replays) — never with a real user's credential.
- State whether user interaction or a prior session is required; a no-interaction ATO from a captured assertion is Critical, a self-only registration quirk is not a finding.
- Include the options/verify request pairs and the exact fields you changed.

---

## 6. SYNCED / CLOUD PASSKEYS — THE CREDENTIAL IS NO LONGER A DEVICE

Most consumer passkeys are now *synced* (iCloud Keychain, Google
Password Manager, third-party managers), not device-bound. That changes
what several classic checks mean — test for the mismatch between the
server's assumptions and sync reality:

- **Sign counter is often 0 forever.** Synced providers frequently do
  not maintain a per-authenticator clone counter the way hardware keys
  do. A server that *rejects* counter==0 breaks legitimate synced
  users; a server that *relies* on counter regression for clone
  detection gets nothing. The finding is a program claiming clone
  detection / hardware-backed assurance while accepting synced
  credentials — frame it as an assurance mismatch, not a bypass.
- **Attestation proves almost nothing for synced keys.** AAGUIDs of the
  big sync fabrics identify the *provider*, not a hardware device.
  If enrollment policy says "hardware keys only" but registration
  accepts a synced provider's AAGUID (or `attestation: none` from one),
  the policy is unenforced — demonstrate by enrolling your own synced
  passkey against the stated policy.
- **The cloud account is now part of the TCB.** Whoever controls the
  victim's Apple/Google account can sync the passkey to a new device.
  That is by design — but it makes the *cloud account's* recovery flow
  the passkey recovery flow (see §8). Note it in the report's threat
  model; do not claim it as a standalone bug.
- **Sync lag / revocation lag:** delete a passkey on device 1; a synced
  copy on device 2 may still authenticate until sync propagates, and a
  server-side credential deletion is the only reliable kill. Test
  server-side deletion (§3) from a *second* enrolled device, not the
  one you deleted on.

## 7. CROSS-DEVICE / HYBRID (caBLE) FLOWS — TWO SESSIONS, ONE CEREMONY

Hybrid transport splits the ceremony across machines: the desktop
browser shows a QR code, the phone approves over a BLE-proximity
tunnel. There are now *three* bindings to test: phone↔tunnel,
tunnel↔desktop session, desktop session↔account.

- **QR relay / session mix-up:** the desktop session that displays the
  QR must be the session that gets logged in when the phone approves.
  Test: start a hybrid ceremony in browser session A, and in parallel
  start one in session B (your second browser/profile). If the phone's
  single approval can be routed to the wrong desktop session — or if
  the state token in the QR payload is accepted by a session that did
  not mint it — an attacker who tricks a victim into scanning *the
  attacker's* QR logs the attacker in as the victim. BLE proximity is
  the spec's mitigation for exactly this; a flow that completes with
  the phone demonstrably remote (different network, no BLE peer) has
  skipped the proximity proof and reduced caBLE to a phishable QR.
- **State-token hygiene:** the QR encodes a short-lived state/secret.
  Check TTL (minutes, not hours), single-use (a photographed QR must
  not work twice or after the first ceremony completes), and whether
  the desktop polls a status endpoint that leaks ceremony state to
  anyone holding the session ID.
- **Fallback inside hybrid:** if the hybrid attempt fails or times out,
  does the desktop fall back to password/OTP *in the same session*
  without the risk signals the passkey path carried (§5 again, now
  with a cross-device twist)?
- **Phone-side account confusion:** the phone approves for whichever
  account its authenticator selects. If the desktop ceremony was
  started for account A (pre-auth, username entered) but the phone
  presents account B's credential, the server must bind the result to
  the credential's account — and must not log the desktop in as A
  holding B's assertion, or as B into a session fixated for A.

Prove hybrid findings with your own two devices/profiles and your own
two accounts only; a "victim scans attacker's QR" proof uses *your*
phone scanning *your* second session's QR.

## 8. RECOVERY EDGE CASES — WHERE PASSKEY ASSURANCE GOES TO DIE

A passkey deployment is exactly as strong as its weakest recovery
path. Enumerate every path that can add, remove, or bypass a passkey:

- **Email-only recovery + passkey enrollment:** if a magic-link or
  OTP-to-email recovery session can immediately enroll a new passkey
  with no step-up, then mailbox access = permanent account access,
  and the passkey's phishing resistance is irrelevant. Walk the full
  chain on your own account: recover → enroll → log in fresh. This is
  the single most common real-world passkey ATO pattern.
- **Recovery that does not revoke:** password reset via recovery
  leaves previously enrolled passkeys valid. If the program's model
  is "recovery implies possible compromise, rotate credentials",
  surviving old passkeys (including an attacker's, enrolled earlier
  via §3) defeat the recovery. Test: enroll passkey, run recovery,
  authenticate with the pre-recovery passkey.
- **Helpdesk / support reset:** support flows that remove all
  passkeys or reset MFA on a ticket are social-engineering surface —
  document the documented process; test only what the program
  authorizes, never impersonate support or a user.
- **Cloud-account recovery restoring passkeys:** recovering the
  Apple/Google account restores synced passkeys automatically. If the
  target *also* treats "has a passkey" as a strong signal for its own
  recovery decisions (e.g. passkey possession skips identity checks),
  the target has silently delegated its recovery assurance to the
  cloud provider's — name that delegation in the report.
- **Lost-device self-service:** "I lost my passkey device" flows that
  downgrade to SMS OTP reintroduce SIM-swap risk the passkey was
  deployed to remove. Frame with the assurance delta, and check the
  flow still requires the account's other factors rather than OTP
  alone.
- **Enrollment during recovery sessions:** a session created *by* a
  recovery flow is low-assurance by definition. It must not be able
  to enroll passkeys, change recovery factors, or delete existing
  passkeys without fresh full authentication. Test each verb
  separately — enrollment is the one most often left open.

## FALSE-POSITIVE TRAPS

- Counter == 0 or `none` attestation on a consumer service that never
  claimed hardware assurance — expected for synced passkeys, not a
  finding.
- A "replay" that only works because you replayed within the same
  still-open ceremony window and the challenge had not yet been
  consumed by a *successful* verify — finish the legitimate login
  first, then replay.
- Origin acceptance of the target's own subdomains where the RP ID is
  legitimately the registrable domain and subdomains are first-party
  controlled — the finding needs an attacker-controllable origin
  (UGC host, tenant subdomain), not just a sibling.
- Hybrid QR "phishing" claimed without showing the proximity/binding
  failure — caBLE with BLE enforced resists remote relay by design;
  the bug is the missing enforcement, not the QR's existence.

## REPORTING CHECKLIST — ADDITIONS

- [ ] Credential type identified: device-bound vs synced (provider/AAGUID), and the assurance the program claims for it
- [ ] Hybrid findings state which binding failed (tunnel, desktop session, or account) and whether BLE proximity was enforced
- [ ] Recovery walk documented end-to-end: recovery factor → session assurance → passkey enroll/delete attempted → result
- [ ] Pre/post-recovery credential validity tested (old passkey after reset)
- [ ] All proofs on owned accounts/devices; no support impersonation, no real-user credentials
