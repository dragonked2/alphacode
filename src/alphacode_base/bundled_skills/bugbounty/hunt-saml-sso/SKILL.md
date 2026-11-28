---
name: hunt-saml-sso
description: SAML, OIDC federation, SCIM and device-code hunting — XML signature wrapping, assertion validation flaws, IdP/SP confusion, OIDC claim trust, SCIM provisioning abuse, OAuth device-code phishing seams. Pairs with hunt-oauth, hunt-mfa, hunt-account-recovery.
---

# SAML / OIDC / SCIM / DEVICE-CODE — Advanced Guide

**Core:** Federation moves the authentication decision to someone else's message. Every federation bug is the SP trusting something in that message it didn't verify: a signature that doesn't cover the assertion it uses, an identity claim mapped to the wrong account, a provisioning event applied to the wrong tenant, or a code approved in the wrong context. (`hunt-oauth` covers the OAuth grants themselves; this skill covers the federation layer.)

## 1. SAML — SIGNATURE & ASSERTION VALIDATION

- **Signature wrapping (XSW):** keep the validly-signed assertion, inject a second unsigned assertion with the victim's NameID *before/after* it. Lax parsers verify the signed node but read identity from the injected one. Variants: move the signed assertion into `Advice`/`Extensions`, duplicate `Assertion` elements, namespace confusion. The test is always: *which node did the signature cover, and which node did the app read?*
- **Signature stripping / unsigned assertions:** remove the `Signature` element entirely; or sign with an empty/self-signed cert when the SP accepts any embedded `X509Certificate` instead of pinning the IdP's metadata cert.
- **Key confusion:** SP validates against the cert *inside the message* (attacker generates their own IdP keypair and signs as anyone), or accepts both the metadata cert and embedded cert with OR logic.
- **Canonicalization/parser differentials:** comment injection in NameID (`victim<!---->@target.com`), duplicate attributes, XXE in the SAML parser (pair with `hunt-xxe`), assertion with two `NameID`s, `SubjectConfirmation` ignored (bearer assertion replay from any context).
- **Time & replay:** `NotOnOrAfter` ignored or with huge skew, assertion replayed after logout, `InResponseTo` not checked (IdP-initiated response accepted on an SP-initiated-only flow = login CSRF / assertion injection), `AudienceRestriction` not validated (assertion minted for another SP accepted here — cross-service token confusion).
- **Recipient/Destination mismatch:** assertion addressed to a different SP entityID/ACS URL accepted — the multi-tenant seam (§3).

## 2. IDENTITY MAPPING — WHERE ATO ACTUALLY HAPPENS

- **NameID → account mapping by email alone:** if the SP finds the account by the assertion's email claim and the IdP lets users set unverified emails, anyone at that IdP owns any account. Test with your own IdP tenant / a public IdP where you control the email attribute.
- **Case/Unicode normalization seams** between IdP identity and SP account lookup (see `hunt-account-recovery` §2).
- **Attribute trust:** groups/roles taken from assertion attributes (`groups: ["admin"]`) that the IdP lets end users edit (self-service profile attributes) = privilege escalation by claim forgery.
- **Just-in-time provisioning:** first SSO login auto-creates an account — test creating accounts in *other tenants* by asserting their domain, default role assignment, and whether a deprovisioned (disabled) user is re-created/re-enabled by JIT.
- **Account linking:** SSO login with an email matching an existing password account must require proof, not silent merge (pre-hijacking, `hunt-account-recovery` §6).

## 3. MULTI-TENANT / IdP CONFUSION

- Tenant A configured with IdP X; can an assertion from tenant B's IdP (same vendor, different tenant) authenticate into tenant A? entityID/issuer checks are per-tenant or global?
- IdP-initiated (unsolicited) SSO enabled where the program expects SP-initiated only.
- SP metadata/ACS endpoints that accept any `RelayState` → open redirect post-login (chain with token leakage via Referer on the landing page).
- Domain-claim verification for IdP setup: an attacker tenant admin claiming `victim.com` as their IdP's domain (DNS/email verification weak or absent) then SSO-ing as any `@victim.com` user into *other* services is the federation endgame — test the claim flow with your own two tenants.

## 4. OIDC-SPECIFIC TRUST FLAWS

- `iss` accepted from the token body instead of the discovery document pinned per tenant; mixed-issuer attacks on multi-tenant OIDC.
- `aud` not checked, or checked against client_id of a *different* app in the same tenant (token substitution across apps).
- ID token accepted where an access token is required (and vice versa); `at_hash`/`c_hash` unchecked on hybrid flows.
- `nonce` not validated on implicit/hybrid flows (replay), `amr`/`acr` ignored where the app promises MFA (see `hunt-mfa` §6).
- JWKS fetched from a token-supplied `jku`/`x5u` header, or `kid` path/SQL injection against the key store — key-source confusion beats signature math every time.
- Back-channel logout / session revocation not honored: IdP-disabled user keeps SP sessions (test revocation lag).

## 5. SCIM PROVISIONING ABUSE

- **Bearer token scope:** SCIM tokens are god-keys for identity lifecycle. Token for tenant A usable on tenant B's `/scim` endpoints? Token survives admin offboarding? Scoped to read but writes accepted?
- **Deprovisioning semantics:** `active: false` (soft) vs DELETE (hard) — does the app actually end sessions and API tokens on deprovision, or just block the next login? Deprovision-then-reprovision with the same externalId must not resurrect the old account's data/roles.
- **Group push escalation:** SCIM group membership pushed from the IdP granting app roles — a group *name* collision (`Admins` vs the app's internal admin group) or a PATCH that adds the attacker to a privileged group by id guessing.
- **Filter/lookup confusion:** `GET /Users?filter=userName eq "..."` responses used for account enumeration and for matching the wrong user on sync (duplicate userName across tenants).
- **Unauthenticated schema/service-provider endpoints** leaking tenant config and token metadata.

## 6. OAUTH DEVICE-CODE SEAMS

- Device-code flow enabled on clients that shouldn't have it (public clients for the main web app) — the phishing seam: attacker starts a device flow, victim approves on the real verification page, attacker gets tokens. The app's defense is UX: does the approval page show *what* is being approved (app name, scopes, requesting device/IP) and warn on mismatch?
- `user_code` entropy and throttling on the verification endpoint (short codes + no limit = guessable approvals), device-code lifetime, polling interval enforcement (`slow_down` ignored by the token endpoint).
- Approval while already signed in as a *different* user than the code expects — code must bind to the approving identity shown on screen.

## REPORTING CHECKLIST
- For SAML, always state: which node was signed, which node was consumed. Include the full modified response (base64 + decoded) and the IdP/SP pair used.
- Two tenants / two IdP configurations you control for every cross-tenant claim.
- Distinguish signature-validation flaws (Critical) from missing best-practice checks with no demonstrated identity impact (informational until chained).
- For SCIM/device-code, show the lifecycle effect (session lived, role granted, token issued), not just the accepted request.
