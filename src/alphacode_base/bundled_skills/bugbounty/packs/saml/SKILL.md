---
name: pack-saml
description: SAML decision pack — prove assertion validation failures against your own IdP/test tenant, or close SSO surfaces with signature and binding controls.
---

# Pack: SAML (decision layer)

Companion to `hunt-saml-sso`, which catalogs assertion attacks. This
pack decides whether a service provider actually validates what it
trusts — signature, issuer, audience, conditions, subject binding —
using assertions from an identity provider and tenant you control.
The core discipline: every tampered assertion names *your* test user;
you prove the SP accepted what it should have rejected, never that
you can become someone else on a shared tenant.

## 1. Scope & safety gate

- Test only SP/IdP pairs in scope, with a test tenant and test users
  you own. If the program provides no test tenant, SAML tampering
  against a production tenant shared with real users is out of
  bounds; limit work to metadata/configuration review and say so.
- Tampered assertions always carry your own NameID/attributes. The
  finding is "SP accepted an assertion it should have rejected," not
  impersonation of a real person.
- Do not replay captured assertions beyond the single controlled
  replay experiment in §4, and only your own. Do not collect or
  store other users' assertions.
- No XML parser abuse: entity-expansion and parser-differential
  probes that could stall a shared SP are lab-only. Structure
  probes stay small and well-formed except for the one property
  under test.
- Stop conditions: an experiment lands you in a tenant/account that
  is not yours (log out immediately, record timestamp, disclose), or
  the SP begins erroring for legitimate logins.

## 2. Threat model & invariant

In SAML SSO, the IdP issues a signed XML assertion; the SP validates
it and creates a session. The attacker controls the browser leg and
can present arbitrary XML to the assertion consumer service (ACS).
Security rests entirely on SP validation.

Invariant to test, per SP/tenant configuration:

> The SP creates a session only for an assertion that is signed by
> the configured IdP key, issued by the expected entity, addressed to
> this SP (audience/recipient), within its validity window, not
> previously consumed, and whose subject/attributes are taken from
> the signed portion only.

Failure shapes:

| Shape | Meaning |
|---|---|
| Signature not verified | Unsigned or self-signed assertions accepted |
| Signature wrapping | Signed element validated, different (attacker) element consumed |
| Comment/truncation parsing | NameID parsing differs between validator and account lookup |
| Conditions ignored | Expired, wrong-audience, or wrong-recipient assertions accepted |
| Issuer confusion | Assertion from another IdP/tenant accepted here |
| Attribute trust | Unsigned or attacker-added attributes (role/group) honored |
| Replay | Same assertion accepted repeatedly |
| ACS/binding gaps | Assertions accepted at wrong endpoints or via unintended bindings |

## 3. Surface inventory

Inventory before tampering:

- SP metadata: entity ID, ACS URLs and bindings, NameID formats,
  signing/encryption requirements as advertised.
- IdP metadata: entity ID, signing certificates, SSO endpoints —
  and whether the SP pins the certificate or fetches trust dynamically.
- Tenant model: single-tenant SP vs multi-tenant with per-tenant
  IdP config; how the tenant is selected (subdomain, entity ID,
  RelayState) and whether selection is attacker-controlled.
- Attribute mapping: which attributes drive account matching, role/
  group assignment, and provisioning (just-in-time creation?).
- Session establishment: what the SP session contains, whether
  attributes are re-read per login, logout behavior (SLO support).
- Fallback auth: password login beside SSO, and whether SSO-only
  enforcement can be bypassed via the fallback.

Rig: your test tenant, your IdP (or the program's test IdP), two test
users with different roles, and a captured legitimate assertion for
your own user as the baseline artifact.

## 4. Detection workflow (ordered experiments, controls)

Each experiment changes exactly one property of your legitimate
assertion; everything else stays valid. That isolation is what makes
acceptance meaningful.

1. **Baseline (control).** Legitimate login as your test user;
   capture assertion, session, role. Also confirm a garbage POST to
   the ACS fails cleanly.
2. **Signature removal.** Same assertion, signature stripped.
   Acceptance = signature not verified.
3. **Signature corruption.** Valid structure, altered signature
   value. Acceptance = verification absent or fail-open. (Removal
   and corruption are separate: some SPs verify only if present.)
4. **Self-signed substitution.** Assertion signed with your own key,
   IdP entity ID unchanged. Acceptance = certificate not pinned to
   the configured IdP.
5. **Wrapping structure.** Legitimate signed assertion plus an
   additional unsigned assertion/element carrying your second test
   user's identity. Which identity the session gets decides whether
   the consumed element is the validated one.
6. **Conditions violations.** One at a time: expired NotOnOrAfter,
   NotBefore in the future, wrong Audience, wrong Recipient. Each
   acceptance is its own finding line.
7. **Issuer substitution.** Assertion from your second test IdP/
   tenant presented to the first tenant's ACS. Acceptance =
   issuer/tenant binding failure.
8. **Attribute tampering.** Add or alter a role/group attribute in
   an otherwise legitimate assertion for your low-role test user;
   check session role. Then the same inside vs outside the signed
   portion, to localize what is trusted.
9. **NameID parsing differential.** Comment/whitespace/case variants
   of your own NameID that could map to your second test user under
   a different parser; session identity decides. Both identities are
   yours — the differential is the finding.
10. **Replay.** Re-present your consumed assertion once. Acceptance
    beyond a short clock-skew window = replay protection absent.
11. **RelayState / tenant selection.** Tamper RelayState to point at
    your second tenant or an external URL; check where the session
    lands and whether open-redirect behavior appears (hand redirect
    specifics to `pack-open-redirect`).

Decision rule: a validation failure is confirmed when the SP creates
a session from a single-property-violating assertion, with baseline
success and garbage failure on record.

### Edge cases that change the verdict

- **Encrypted assertions:** encryption without signing, or signing
  the response but not the assertion, leaves tamper room; inventory
  which element is signed before experimenting.
- **Multiple assertions:** responses carrying two assertions where
  the SP picks the second are wrapping-adjacent; your two test
  identities decide which is consumed.
- **NameID format confusion:** email-format vs persistent-format
  NameIDs mapping to the same account differently across tenants;
  test with your users in both formats if offered.
- **IdP-initiated flow:** unsolicited responses accepted without a
  prior AuthnRequest weaken RelayState/tenant binding; test with
  your IdP initiating to your tenant.
- **Logout (SLO) gaps:** sessions surviving IdP logout are lifecycle
  notes coordinated with `pack-session`, not assertion failures.
- **Metadata refresh trust:** SPs fetching IdP metadata from a
  tenant-supplied URL inherit that URL's trust; configuration
  review only, unless your tenant supplies the URL.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are your own assertion with one property changed; families
name the property.

- **Unsigned assertion** (signature removed).
- **Corrupted-signature assertion.**
- **Self-signed assertion** under the expected issuer name.
- **Wrapped assertion:** valid signed element plus unsigned sibling
  carrying your second identity.
- **Expired / not-yet-valid assertion.**
- **Wrong-audience / wrong-recipient assertion.**
- **Foreign-issuer assertion** from your second test tenant/IdP.
- **Attribute-added assertion:** role/group attribute injected for
  your low-role user.
- **NameID-variant assertion:** comment/whitespace/case forms of your
  own identifiers.
- **Replayed assertion:** your consumed assertion, once.

Out of bounds: assertions naming real users, parser DoS shapes,
certificate attacks against the real IdP, and credential/session
harvesting. If a family cannot be run inside your test tenant, it is
recorded as untested with the reason, not improvised on production.

## 6. Proof packet

- Rig: SP/IdP entity IDs, tenant, test users and roles, metadata
  excerpts showing advertised requirements.
- Baseline assertion (redacted to your test data) and session proof.
- Per-experiment: the single property changed, the assertion diff
  summary, ACS response, and resulting session identity/role.
- Which invariant clause failed, in one sentence per experiment.
- Tenant-binding statement: whether cross-tenant acceptance was
  tested between your tenants or remains inference.
- Cleanup: test sessions logged out, test users/tenant state noted.

## 7. False-positive guards

- **Advertised vs enforced metadata:** metadata claiming signed
  assertions required is not evidence; only tamper experiments count.
- **IdP-side enforcement:** if your IdP refuses to issue the tampered
  assertion, you have tested the IdP, not the SP. Tampering happens
  on the browser leg after issuance.
- **Clock skew:** acceptance seconds past expiry is skew tolerance;
  use clearly expired windows (hours) before claiming conditions are
  ignored.
- **JIT provisioning:** a session for a new test identity may be
  intended provisioning; the finding is provisioning from an
  *invalid* assertion or with attacker-chosen privileged attributes.
- **Attribute mapping by design:** roles legitimately driven by IdP
  attributes are correct when the assertion is valid; tamper
  acceptance is the bug, attribute trust itself is not.
- **Error-page acceptance:** a 200 from the ACS without a session is
  not acceptance; prove session identity.

## 8. Severity & impact calibration

- **Critical:** unsigned/self-signed/wrapped assertions accepted —
  authentication bypass for any account in the tenant, argued from
  your test-user proof.
- **High:** cross-tenant issuer confusion, attribute tampering
  granting privileged roles, NameID differential mapping to another
  account class.
- **Medium:** conditions ignored (expired/wrong-audience accepted),
  replay accepted, RelayState tenant confusion without privilege gain.
- **Low:** metadata misadvertising with enforcement intact, SLO
  gaps, RelayState open redirect alone (see open-redirect pack).
- Calibrate on tenant blast radius: multi-tenant SPs where one
  tenant's config failure exposes others rate higher; single-tenant
  test findings argue by mechanism to production only if the same
  code/config path is evidenced.

## 9. Chaining

- **Validation failure → account takeover:** argued by mechanism from
  test-user proof; never completed against real users.
- **Attribute tamper → privilege escalation:** role attribute honored
  from invalid assertion; session role read-back is the proof.
- **Issuer confusion → tenant escape:** your tenant A's assertion in
  tenant B; both tenants yours.
- **SSO bypass + fallback login:** SSO-only enforcement defeated via
  password fallback for SSO-provisioned accounts; test with your
  provisioned test user.
- **RelayState → open redirect/phishing:** hand off to
  `pack-open-redirect`; keep this claim to the binding failure.

## 10. Remediation & retest verification

Expected fixes: verify signature against pinned IdP certificate and
require it; consume only the signed element (strict schema/ID
referencing); validate issuer, audience, recipient, conditions with
bounded skew; replay cache on assertion IDs; attribute extraction
from signed content only; tenant binding checked against configured
entity IDs.

Retest protocol:

1. Baseline legitimate login still works for both test users/roles.
2. Every previously accepted tamper family now rejected, one
   property at a time.
3. Wrapping variant re-run specifically — signature fixes often
   leave element-selection gaps.
4. Cross-tenant issuer probe re-run.
5. Metadata updated to match enforced behavior.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-signature-failure` | Unsigned/corrupt/self-signed accepted | Single-property experiments |
| `confirmed-wrapping` | Consumed element ≠ validated element | Two-identity session proof |
| `confirmed-conditions-ignored` | Expired/wrong-audience accepted | Per-condition results |
| `confirmed-issuer-confusion` | Foreign tenant/IdP assertion accepted | Two-tenant proof |
| `confirmed-attribute-tamper` | Injected role/group honored | Role read-back |
| `validation-holds` | All tamper families rejected | Experiment negatives |
| `config-review-only` | No test tenant; metadata reviewed | Reason recorded |
| `untested` | SP/tenant inventoried, no experiments | — |

Close the class when every SP/tenant has a state; `config-review-only`
must name what a test tenant would unlock.
