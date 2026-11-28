---
name: hunt-mfa
description: Modern MFA hunting — push fatigue and number-matching bypass, OTP throttling differentials, remember-device token theft/replay, backup-code abuse, MFA-vs-recovery ordering, step-up gaps on sensitive actions. Pairs with hunt-otp, hunt-account-recovery, hunt-auth-bypass.
---

# MODERN MFA — Advanced Guide

**Core:** MFA fails at the seams, not the math: the prompt UX, the enrollment and recovery flows around the second factor, the "remember me" shortcut that quietly replaces it, and the sensitive actions that never ask for it. Hunt the seams. (`hunt-otp` covers the code value/comparison itself; this skill covers everything around it.)

## 1. PUSH FATIGUE & APPROVAL PROMPTS

- **Prompt bombing economics:** with valid password only (your test account), trigger N login pushes in a row. Count: how many before the server throttles, locks, or alerts? No throttle + no alert = fatigue attack is viable; demonstrate a bounded burst (10-20) on your own account, never a real user.
- **Number matching absent:** if the push is approve/deny with no number-matching or context (IP, location, app), a single distracted tap completes the attacker's login. Record whether the prompt shows *which* session/app is asking — blind prompts are reportable when combined with no throttling.
- **Prompt context forgery:** does the push display attacker-controlled text (device name, app name from OAuth client registration)? A prompt that can be made to read "IT Security — please approve" is a social-engineering multiplier.
- **Parallel sessions:** start 5 login attempts; approve the push once — how many sessions get in? Approval must bind to exactly one attempt id.
- **Push token theft surface:** mobile push approval endpoints callable with the session's pre-MFA token from another device = the pre-auth token *is* the second factor. Test approval from a different IP/device than the one that started login.

## 2. THROTTLING DIFFERENTIALS (where the limit actually lives)

Test the same wrong-code volume against each surface and compare — the weakest is the finding:
password login · OTP verify · backup-code verify · push resend · SMS resend (cost/toll-fraud angle) · MFA *reset* attempts.
- Limits keyed per-IP only (rotate X-Forwarded-For if trusted, or IPv6 /64 rotation), per-account only (distributed guessing across accounts), or per-session only (new session = new budget) are all bypassable designs.
- **Lockout asymmetry:** a lockout that locks the *victim* out after attacker failures is a DoS finding; a lockout with no victim notification hides fatigue attacks.
- SMS/voice resend with no cap = toll fraud against the program's provider account; demonstrate small (5-10) and extrapolate honestly.

## 3. REMEMBER-DEVICE / TRUSTED-DEVICE TOKENS

The "skip MFA for 30 days" cookie is a bearer credential equal to the second factor — hunt it like one:
- **Binding:** is the token bound to device fingerprint/IP, or is it a raw cookie value that works replayed from another machine? Replay from a clean browser/IP is the test.
- **Lifetime & rotation:** survives password change? MFA reset? email change? (It must die at all three — check `hunt-account-recovery` §7 list.)
- **Scope:** one token per device or one global token? Token readable by JS (`HttpOnly` absent) turns any XSS into MFA bypass.
- **Enrollment:** can a *pre-MFA* or low-assurance session set a trusted device? Trust must only be granted from a fully-authenticated session.
- **Revocation UI:** "sign out all devices" / MFA settings page must actually invalidate trusted tokens, not just sessions.

## 4. ENROLLMENT & FACTOR LIFECYCLE

- Adding a second factor (TOTP app, passkey, SMS number) requires current password or an existing factor — a bare session must not be able to enroll (persistent takeover). See `hunt-passkeys` §3 for the passkey form.
- Removing a factor requires step-up; removing the *last* factor when the program mandates MFA is a policy bypass.
- Factor change notifications to the old factor/email — silent change = finding multiplier.
- TOTP enrollment: secret shown again after enrollment (must be one-time), enrollment QR re-fetchable from settings, TOTP accepted with wide window (±5 steps) + no throttle, same TOTP code reusable within its window (must be consumed).
- SMS factor: number change flow is an email-change-class event — re-auth + old-number notification (see `hunt-account-recovery` §2).

## 5. STEP-UP GAPS (MFA present, never asked)

Login MFA means little if the crown-jewel actions don't step up. With a session that has *not* done MFA in this session (or an aged session), attempt:
change email · change password · add passkey/API key · view/export data (bulk PII, financial records) · initiate payout/withdrawal · change payout destination · admin/role grants · delete account · disable MFA itself.
Each success without step-up is its own finding candidate; payout-destination change without step-up is usually the highest paid.

## 6. MFA-vs-RECOVERY & SSO ORDERING

- Recovery completing without MFA then landing in a full session = MFA decorative (full matrix in `hunt-account-recovery` §4).
- SSO/SAML login that skips the *application's* MFA because the IdP "did MFA" — verify the app checks the IdP's `amr`/`acr` claims; an IdP login with password-only must not satisfy an app policy of MFA. Pair with `hunt-saml-sso`.
- Social-login accounts with no password often have no MFA enrollment path at all — test whether sensitive actions (§5) are reachable on such accounts.
- API tokens / PATs minted pre-MFA that bypass MFA-gated API scopes: token scope must not exceed the session assurance that created it.

## REPORTING CHECKLIST
- State the seam precisely: prompt UX, throttle differential, trusted-token replay, enrollment, or step-up gap — "MFA bypass" alone will be triaged down.
- Own accounts only for fatigue bursts; keep bursts small and extrapolate with the measured limit (or absence of one).
- For trusted-token replay, show the second machine/IP in evidence.
- Chain honestly: password-only prerequisite means the finding is "second factor defeated given the first" — say so, and show why the first factor is realistically obtainable only if you have evidence (breach corpus is not evidence).
