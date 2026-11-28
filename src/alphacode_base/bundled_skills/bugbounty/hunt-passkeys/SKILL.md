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
