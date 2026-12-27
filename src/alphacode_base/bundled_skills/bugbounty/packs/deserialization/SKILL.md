---
name: pack-deserialization
description: Decision layer for insecure deserialization — trust-boundary analysis, format fingerprinting, benign canary objects and RCE-claim discipline.
---

# PACK: INSECURE DESERIALIZATION (DECISION LAYER)

This pack decides *whether attacker-controlled bytes reach a native
deserializer, and what that proves*. `hunt-deserialization` holds
format fingerprints and per-stack notes; this pack is the
adjudication layer between "a serialized blob exists" and a finding.
Presence of a format is not a vulnerability. The vulnerability is
an unauthenticated trust boundary crossed by bytes the server
reconstructs into objects without integrity or type restriction.

## 1. Scope & safety gate

- Work only with serialized values issued to your own account/
  session, and objects you construct to carry canary markers.
- No gadget-chain payloads, no code-execution attempts, no
  denial-of-service shapes (deeply nested or expansion-heavy
  structures) against production systems. Capability is shown
  with benign objects and integrity failures, or not shown.
- If the program wants execution proof, it will say so and provide
  the environment; default depth is: format identified, integrity
  absent, type/field tampering accepted, effect observed in your
  own account state.
- Tampering with session/auth objects: your own session only,
  values that affect only your account (a marker field, a
  preference, a role flag on your own fixture where the program
  permits privilege-boundary proof with a second account as
  control).
- Message-queue/cache surfaces: only queues/topics your fixture
  legitimately publishes to; never inject into shared pipelines.
- Keep a pristine copy of every original value; restore your
  session/account state after tampering and record the restore.
- Gate record: value location, issuing flow, account, program
  depth allowance, restore plan.

## 2. Threat model & invariant

The invariant: **the server must not reconstruct objects from
attacker-controlled bytes unless integrity is verified and the
resulting types are restricted to a safe allowlist.** Either
control alone can suffice; absence of both is the finding.

Classify the surface on three axes before probing:

| Axis | Safe end | Dangerous end |
|---|---|---|
| Integrity | Signed/encrypted, verified before parse | Raw or merely encoded (base64 is not integrity) |
| Type restriction | Data-only format or strict allowlist | Native format, arbitrary class reconstruction |
| Reachability | Authenticated, own-object, low privilege | Unauthenticated or cross-tenant value accepted |

Claim ladder — evidence must match the rung claimed:

| Rung | Claim | Evidence |
|---|---|---|
| D1 | Serialized format present in client-reachable value | Fingerprint of your issued value |
| D2 | Integrity absent: tampered bytes parsed | Benign field change accepted, effect seen |
| D3 | Type confusion/object injection | Substituted type/field alters server behaviour |
| D4 | Code execution | Only program-authorised harmless canary |

D1 alone is inventory. D2 with a security-relevant field is a
finding. D3 is a strong finding. D4 is never inferred from D1–D3
in the report's claim line; it may be discussed as risk where a
named vulnerable library/version is evidenced.

Format families and their judgement differences:

- **Native binary** (Java serialization, .NET BinaryFormatter,
  PHP serialize, Ruby Marshal, Python pickle): object
  reconstruction by design; integrity is the whole game.
- **Typed text** (JSON with type fields, YAML with custom tags,
  XML serializers with type names): danger depends on whether
  type names are honoured and allowlisted.
- **Data-only** (plain JSON, safe YAML loader, protobuf with
  fixed schema): normally not this class; a finding needs a
  type-confusion step beyond parsing.
- **Signed tokens** (JWT and kin): signature verification order
  and algorithm handling belong to the JWT pack; here only if
  the payload itself is natively deserialized after verification.

Threat model: an attacker who can supply or modify a serialized
value the server trusts — cookie, hidden field, cache entry,
queue message, imported file — gaining field/type control inside
server-side objects.

## 3. Surface inventory (where it hides, signals)

For each candidate record: location, issuer, format fingerprint,
integrity markers, whose value it is, what the object controls.

- **Cookies:** session/state cookies with base64 blobs, framework
  view-state fields, remember-me tokens, preference objects.
- **Hidden form fields / view state:** page state round-tripped
  through the client, wizard state, cart objects.
- **API parameters:** base64/hex blobs in JSON fields, `state`,
  `context`, `payload`, `data` parameters, export/import tokens.
- **Cache and session stores:** values written by one service,
  read by another; poisonability judged with the cache pack.
- **Message queues / job payloads:** background-job arguments,
  webhook deliveries re-queued, scheduled-task definitions a
  user can influence.
- **File import:** session/backup/workspace restore, saved-game
  or project files, plugin/theme state, `.ser`-shaped uploads.
- **RPC/remoting:** Java RMI/JMX, .NET remoting, Erlang/Elixir
  distribution, memcached/Redis protocol surfaces — usually
  network-position dependent; scope check first.
- **Mobile/desktop sync:** locally stored serialized state synced
  to the server and trusted on arrival.

Signals: magic-byte/base64 prefixes from `hunt-deserialization`,
framework view-state fields, error messages naming deserialization
classes, values that change predictably when your profile changes,
length/structure that tracks object fields rather than opaque IDs.
An opaque random token that never changes with state is probably a
server-side lookup key — D1 fails, close the row.

Prioritise values controlling authorisation-relevant fields
(role, tenant, balance, feature flags) and unauthenticated
reachability; a tamperable UI-preference object is a footnote.

## 4. Detection workflow (ordered experiments, controls)

1. **Capture and fingerprint.** Obtain the value through the
   legitimate flow on your account. Identify format family from
   structure/magic; decode layers (base64, compression) offline.
   Record whether any signature/IV-shaped segment exists.
2. **State-correlation check.** Change a profile/session attribute
   legitimately; re-capture. Fields that track state confirm the
   value carries object data, not a lookup key.
3. **Benign tamper (D2).** Modify one harmless field to a canary
   value (display string, numeric preference) keeping structure
   valid. Submit; observe whether the canary takes effect in your
   account view. Effect = integrity absent or not verified.
4. **Integrity controls.** Truncate, corrupt a byte, and submit
   another account's value (your second fixture). Rejection
   shapes tell you whether integrity exists and merely tolerated
   your edit (e.g. unsigned field beside signed core). Acceptance
   of the other account's value is a session-binding result —
   record it under the right class.
5. **Field-sensitivity mapping.** Identify which fields the server
   trusts: identity, role, tenant, expiry, limits. Probe each with
   a canary change affecting only your fixture; map trusted vs
   re-derived-from-server fields. The map is the impact story.
6. **Type-substitution canary (D3).** Where format permits,
   substitute a benign known type/field shape (string where a
   number was, a harmless collection shape) and observe error
   class or behaviour change. Errors naming classes fingerprint
   the deserializer; behaviour change proves type influence.
   No gadget classes, no invocation chains.
7. **Blind-surface handling.** Where no output is visible (queue,
   cache), use a canary whose effect surfaces in your account
   (a marker preference applied, a job result naming your token)
   or a listener request the program permits. No observable =
   signal at best.
8. **Restore and verify.** Resubmit the pristine value / log in
   fresh; confirm account state normal. Record any state that
   persisted from tampering and its cleanup.

Decision points: tamper rejected with integrity error — surface
is controlled; close as negative with the error as evidence.
Tamper accepted but every security field re-derived server-side —
D2 cosmetic; severity follows §8 honestly, often informational.
Format is data-only with schema validation — leave this pack;
type confusion, if any, is judged as input validation.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are benign objects and integrity tests; per-stack syntax
lives in `hunt-deserialization`.

- **Fingerprint probes:** offline decoding of your issued values;
  structure/magic identification without submitting anything.
- **Canary field edits:** one harmless field set to a unique
  marker, structure preserved.
- **Integrity probes:** truncation, single-byte corruption,
  signature-segment removal/replacement with same-length filler,
  cross-account value substitution (your fixtures only).
- **Field-trust probes:** canary changes to identity-adjacent,
  role-adjacent, expiry, and limit fields on your own object,
  one at a time, effect observed in your account.
- **Type-shape canaries:** benign type substitutions (scalar ↔
  collection, string ↔ number, known harmless class name where
  the format carries type names) watching error/behaviour deltas.
- **Length/encoding differentials:** re-encoded equivalents
  (base64 variants, compression on/off) testing whether decoding
  precedes integrity verification.
- **Replay probes:** stale value resubmitted after logout,
  password change, or role change on your account — freshness
  of trusted state.

Excluded: gadget chains, class-loading/JNDI-style lookups,
command-bearing objects, expansion/nesting load shapes, and any
object aimed at another tenant's session or data.

## 6. Proof packet (exact artifacts required to claim)

- Surface record: location, issuing flow, account/role, what the
  object controls in the application.
- Original value (redacted secrets, structure preserved) and
  format fingerprint reasoning.
- Integrity analysis: signature presence/absence, verification
  evidence from tamper/corruption controls.
- D2 evidence: canary field edit, submission, observed effect in
  independent account view.
- Field-trust map: which security-relevant fields are honoured
  vs re-derived, each with its probe result.
- D3 evidence if claimed: type substitution and behaviour/error
  delta, with control.
- Rung claimed (D2/D3/D4) matched to evidence; library/version
  facts if risk discussion mentions known-vulnerable components.
- Restore record: pristine state re-established, persisted
  tamper effects cleaned or named.
- Impact line: the concrete privilege/data consequence inside
  your fixture, and what generalises to other users by design.

A base64 blob and a scanner alert is D1. The packet above, at
D2 with a trusted security field, is the minimum finding.

## 7. False-positive guards

- **Signed and verified.** Tamper rejected = control working,
  even if the format is native. Report nothing; ledger the
  negative with the rejection evidence.
- **Encrypted opaque values.** Inability to edit is not proof of
  safety, but neither is opacity a finding; without a tamper
  effect or oracle, it stays inventory.
- **Data-only formats.** Plain JSON/YAML-safe/protobuf parsing is
  not insecure deserialization; do not relabel input-validation
  bugs to borrow severity.
- **Own-preference tampering.** Changing your own theme/language
  in a client-carried object with no security field trusted is
  intended client state in many designs — informational at most.
- **Server re-derivation.** Fields present in the object but
  ignored in favour of server records are not trusted; the
  field-trust map must show honouring, not presence.
- **Library presence ≠ exploitability.** A known-vulnerable
  deserialization library on the classpath without attacker-
  reachable input is a dependency note, not this finding.
- **Error-message oracles.** Class names in errors fingerprint
  the stack; they do not prove type control. Keep D-rungs honest.
- **Test/debug endpoints.** Deserialization in a debug surface
  unreachable in production configuration is scope/config
  judgement — establish production reachability first.

## 8. Severity & impact calibration

Severity = rung × trusted fields × reachability × tenancy:

- **D2, cosmetic fields only:** informational/low.
- **D2, security field trusted** (role/tenant/expiry/limit on
  your fixture): medium-high, scaled by what the field unlocks.
- **D3 type/object injection into server behaviour:** high,
  even without execution proof, where behaviour change is
  security-relevant.
- **Unauthenticated reachability** raises any rung a band;
  authenticated own-object lowers it.
- **Cross-tenant effect** (your object accepted in another
  tenant context, proven with your two fixtures): high.
- **D4 demonstrated under program rules:** critical. D4 risk
  argued from named library/version + D2/D3 reachability:
  present as the program's pricing decision, claim line stays
  at the demonstrated rung.
- **Queue/cache injection position** required as prerequisite
  discounts unless that position is itself attacker-reachable.

Never price remote code execution from format presence. The
history of this class makes triagers allergic to exactly that.

## 9. Chaining

- Deserialization + session trust: tampered role/tenant field
  becomes authorisation bypass; prove the field, then the
  privileged action on your fixture, as two links.
- Cache poisoning → deserialization: attacker-written cache
  entry deserialized by a worker; cache pack proves write
  position, this pack proves object reconstruction.
- Upload → deserialization: imported state/backup file parsed
  natively; upload pack proves delivery and audience.
- SSRF/internal reach → remoting deserialization: network
  position link judged by SSRF rules; do not assert internal
  reachability from an external canary.
- Deserialization error oracle + info disclosure: separate low
  finding; not a rung upgrade.
- Chain rule: integrity absence is the root link; severity caps
  at the weakest proven link, and the fix targets the boundary.

## 10. Remediation & retest verification

Fixes that close deserialization flaws:

1. Stop deserializing untrusted native formats: move state
   server-side behind an opaque ID, or switch to data-only
   formats with schema validation.
2. Where client-carried state must remain: sign (and encrypt if
   confidential) with server keys, verify before parsing,
   bind to account/session, enforce expiry.
3. Strict type allowlists and lookahead filtering where a typed
   deserializer is unavoidable; reject unknown type names.
4. Remove dangerous library features from the classpath/config
   (auto-type, polymorphic default typing) rather than filtering
   payloads.
5. Queue/cache messages: authenticate producers, schema-validate
   consumers, treat broker contents as untrusted input.

Non-fixes: base64/encoding changes, blocklisting class names in a
WAF, signing after parsing, allowlists that include the dangerous
types for compatibility.

Retest: rerun fingerprint, canary edit, corruption, cross-account
substitution, and field-trust probes. Pass = tamper rejected or
security fields re-derived, legitimate flow intact, stale values
refused after logout/role change. Check sibling values (mobile
API, import path) — fixes often cover the web cookie only.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Value location + issuer recorded | Fingerprint done |
| `format-identified` | D1 fingerprint established | Tamper probes run |
| `integrity-held` | Tamper/corruption rejected | Closed |
| `d2-signal` | Canary edit accepted, effect unclear | Field-trust map done |
| `confirmed` | Full proof packet (§6) at stated rung | Report filed |
| `data-only` | Schema-validated data format evidenced | Closed |
| `blocked-scope` | Surface/queue excluded by program | Scope changes |
| `blocked-fixture` | No account/value issuance access | Fixture obtained |
| `not-applicable` | No client-reachable serialized value | — |

Rules: one row per value location, not per product; `d2-signal`
without a field-trust map is not a severity claim; negatives
record the rejection shape so the surface is not re-hunted on
scanner alerts alone.
