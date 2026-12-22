---
name: mobile-surface
description: Mobile surface — exported components, deep links, WebViews, storage, TLS and backend API trust.
---

# MOBILE SURFACE

**Core:** The app is a client the attacker fully controls; the finding
is almost always what the backend trusts because the app asked.

## STATIC SURFACE
- Manifest/plist: exported activities/services/receivers/providers,
  deep-link and universal-link handlers, backup and cleartext flags,
  network security / ATS exceptions.
- Embedded secrets and endpoints: keys in the binary are public; the
  finding is what they unlock server-side.
- Third-party SDKs: data collection and deep-link handling you inherit.

## DYNAMIC SURFACE
- Deep links and WebView bridges: attacker-controlled URLs reaching
  privileged screens or JS bridges with native capability.
- Local storage: tokens and PII in plaintext stores, logs, clipboard.
- TLS posture: pinning presence is hardening; accepting invalid certs
  or cleartext fallback is the finding.
- IPC: exported components callable by other apps with the app's rights.

## BACKEND TRUST (where the money is)
Mobile APIs often skip the authorization the web app enforces: replay
the app's API as another actor (see hunt-idor), test version-old
endpoints the app no longer uses, and check whether client-side checks
(price, role, entitlement) are re-verified server-side.

## PROOF STANDARD
Static observations are leads. Proof is a server-side effect or data
crossing an actor boundary, demonstrated with test accounts.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
