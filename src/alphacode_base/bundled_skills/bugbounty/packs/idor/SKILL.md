---
name: pack-idor
description: Decision pack for IDOR/BOLA/BFLA — ownership-invariant gates, identity fixtures, proof thresholds, severity and ledger states above hunt-idor.
---

# Pack: IDOR / BOLA / BFLA

This pack is the decision layer, not a payload list. `hunt-idor` owns the
differential technique; this file owns when a result may be called tested,
negative, parked, or confirmed, and how much evidence each claim needs.
Load both. If they disagree on a claim threshold, this pack wins; if they
disagree on technique, `hunt-idor` wins.

Decision summary:

| Question | Answer rule |
|---|---|
| Is a 200 on another id a finding? | No. Content + ownership + policy must all line up. |
| Is an unguessable UUID a defence? | No. It lowers exploitability, never fixes authorization. |
| Is own-account-only access a finding? | No. Cross-principal or cross-tenant is required. |
| Can one endpoint stand for the class? | No. Verbs and sibling routes decide separately. |
| When do we stop enumerating? | At the first confirmed canary hit; breadth is triage data. |

## 1. Scope & safety gate

- Confirm the program authorizes authenticated testing and multiple
  self-owned accounts before creating fixtures. Some programs allow one
  account only; then cross-account IDOR is out of method, not a workaround
  target.
- Every object touched must belong to an identity you created for this
  engagement, or be explicitly designated test data by the program.
- Never enumerate real users' ids to "see if it works". Predictability is
  proven against your own sequential objects, not against strangers.
- Write and delete verbs: only against canary objects you own, created for
  destruction. A successful cross-account DELETE on a real record is harm,
  not proof.
- Stop conditions: response contains a third party's personal data you did
  not plant; a mutation affects a shared/workspace object; rate limits or
  fraud controls trigger. Record, do not re-fire to "confirm".
- Tenant/admin fixtures: only roles the program lets you self-provision.
  Do not buy, borrow, or social-engineer a higher role.
- Export/download endpoints can generate bulk data; request the smallest
  canary export and delete the artifact after hashing it for evidence.
- If scope names specific tenants, subdomains, or API versions, the gate
  applies per surface: an in-scope web route does not authorize its mobile
  or legacy twin.

Gate output, recorded before any probe: authorized identities, object
types in scope, verbs permitted, data-handling rule for accidental hits.

## 2. Threat model & invariant

Invariant: for every request, the server derives the acting principal from
the session/token and checks that principal's relationship to the target
object (owner, member, role, tenant) before reading or mutating it. The
client-supplied identifier selects; it never authorizes.

Failure shapes, named precisely because severity and fix differ:

- BOLA/IDOR (object level): right function, wrong object. Horizontal:
  peer user. Vertical-in-object: object owned by a higher role.
- BFLA (function level): wrong function entirely — a low-privilege caller
  reaches an admin operation, with or without an object id.
- Tenant isolation break: object check passes inside a workspace, tenant
  boundary does not. Usually the highest-impact variant in SaaS.
- Indirect reference failure: the id is opaque (signed, hashed, mapped)
  but the mapping is not bound to the session, so replay across accounts
  works. Opacity is not authorization.
- Mass-assignment-adjacent: ownership fields (`owner_id`, `tenant_id`,
  `role`) accepted from the client on create/update, moving objects across
  the boundary instead of crossing it. Report under this pack only when
  the effect is cross-principal access; otherwise it is business logic.
- Stale authorization: access survives removal from a workspace, share
  revocation, or role downgrade. The invariant is temporal, not just
  spatial.

Attacker model: an ordinary authenticated user with their own account,
no insider knowledge, ids obtained from normal product use, sharing
links, notifications, logs they legitimately see, or predictable schemes.
If exploitation needs an id only obtainable from another bug, that is a
chain, and both links must be proven.

## 3. Surface inventory (where it hides, signals)

Inventory objects before endpoints. For each object type record: id
scheme, owner model, sharing model, tenant scoping, verbs exposed.

High-yield object types:

- Documents, files, attachments, exports, backups, signed download URLs.
- Invoices, orders, payment methods, addresses, tax/VAT records.
- Messages, threads, comments, notifications, support tickets.
- API keys, webhooks, integrations, OAuth grants, sessions/devices.
- Workspace/team members, invites, roles, audit logs, billing seats.
- Drafts, private profiles, saved searches, carts, wishlists.
- Jobs, reports, scheduled tasks, import/export history.

Where ids hide beyond the obvious path segment:

- Query and body fields, GraphQL node ids and nested arguments.
- Headers (`X-Tenant-Id`, workspace selectors), cookies carrying scope.
- Filenames, storage keys, CDN paths, pre-signed URL parameters.
- WebSocket channel names and subscription topics.
- Batch/bulk endpoints taking id arrays; one unchecked element is enough.
- Search, autocomplete, and "recently viewed" that leak other tenants.
- Notification/email deep links that skip the check the UI route makes.
- Old API versions, mobile endpoints, partner/internal routes reusing the
  same object store with weaker checks.
- Error messages and timing that confirm existence (existence oracle —
  low alone, a force multiplier for enumeration).

Signals worth prioritizing: sequential or timestamp-derived ids; ids in
URLs shared between users; endpoints added for export/admin/support;
checks present on GET but the verb matrix was never audited; a frontend
that hides buttons by role while the API trusts the caller.

## 4. Detection workflow (ordered experiments, controls)

Fixtures first, probes second. Minimum fixture set:

- A1: owner account. A2: second account, same role, different tenant or
  no shared workspace. B: same-tenant peer, if tenancy exists.
- Admin/high-role fixture only if self-provisionable in scope.
- Canary objects per type: unique marker string in a private field,
  created by A1, never shared, so any appearance in A2's response is
  unambiguous.

Ordered experiments:

1. Baseline: A1 reads own object. Record status, field set, marker.
2. Negative control: A2 requests a nonexistent id of same shape. Record
   the not-found behaviour; this is what denial should look like.
3. Cross-principal read: A2 requests A1's object id, A2's own session.
4. Unauthenticated read: no session, same id. Separates "public by
   design" from "authenticated but unchecked".
5. Peer-in-tenant read: B requests A1's object. Distinguishes tenant
   isolation from per-object ownership.
6. Verb matrix on the canary: GET, PUT/PATCH, DELETE, plus action
   subroutes (share, export, duplicate, archive) as A2.
7. List/search scope: A2 lists, searches the marker, filters by A1's ids
   in batch parameters.
8. Indirect paths: signed URL replay as A2, deep link, GraphQL node,
   export containing the object, webhook payload inspection.
9. Revocation: share to B, confirm access, revoke, re-request as B.
   Remove B from workspace, re-request. Downgrade role, re-request.
10. Sibling sweep: same object via other API versions, mobile routes,
    bulk endpoints. Each sibling is its own ledger cell.

Controls that must hold or the experiment is void: A2's session is valid
(prove with an own-object read in the same run); ids are copied, not
retyped; cache is bypassed or accounted for (a cached A1 response served
to A2 is a cache bug, different report); feature flags/plan differences
between fixtures are noted, since plan-gating mimics authorization.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes here are identifier substitutions against your own fixtures, not
payloads. Families, in escalation order:

- Direct substitution: A1's id in A2's request, one field at a time.
- Container substitution: A1's tenant/workspace id with A2's object id,
  and the reverse — finds which scope the server actually checks.
- Array smuggling: batch endpoints with `[A2_id, A1_id]`; check whether
  the whole batch is authorized or only the first element.
- Nested reference: parent id owned by A2, child id owned by A1 (and
  reverse) on nested routes; checks often stop at the parent.
- Type confusion: id as string vs integer, negative, zero, float,
  array-wrapped, duplicated parameter — only where the parser difference
  could skip a comparison; stop at behaviour change, do not fuzz blindly.
- Encoded forms: URL-encoding, double-encoding, trailing slash/dot,
  case variation on UUIDs, where routing and authorization may parse
  differently.
- Ownership-field injection: create/update with `owner_id`/`tenant_id`
  set to A1 while acting as A2; verify where the object lands.
- Share-token replay: invite/share link used by a third fixture, after
  expiry, after revocation, with the token but wrong account.
- Existence oracle: existent-foreign vs nonexistent id differentials in
  status, body, size, timing. Record as its own low-severity cell.
- Predictability sampling: create several A1 objects, examine id spacing
  to characterize the scheme. Never sample other users' ids.

Forbidden in this pack: enumerating ranges against production data,
mutating objects you do not own to prove write access, downloading bulk
exports of mixed data. One canary hit per cell is the ceiling.

## 6. Proof packet (exact artifacts required to claim)

A claim needs all of the following, or it stays a lead:

- Fixture map: which account created the object, marker value, tenant/
  workspace memberships, roles, and that no sharing was enabled.
- Baseline transcript: A1 reading own object, marker visible.
- Negative control transcript: A2 reading a nonexistent id, denied shape.
- Attack transcript: A2's session (redacted token, visible identity
  proof such as `/me` in same session) reading A1's object, marker
  visible in response.
- For writes: before/after state read back as A1, showing A2's change;
  for deletes: A1's subsequent not-found, on a canary built to die.
- Policy statement: why A2 should not have access — product behaviour,
  sharing settings screenshot/state, or documentation. "It returned 200"
  is not a policy.
- Reproduction from a clean session (fresh login as A2) to kill cache and
  session-confusion explanations.
- Scope note: endpoint, API version, object type, verb. Claims do not
  generalize across siblings without their own transcripts.
- Impact bound: what data/action the object exposes, id scheme and how
  an attacker obtains ids, whether enumeration is feasible.

Redact tokens and cookies; keep request/response pairs complete enough
that triage can replay with their own fixtures without asking questions.

## 7. False-positive guards (look-alikes and how to kill them)

- Public-by-design objects: profiles, published posts, shared links.
  Kill: check sharing state and an unauthenticated read; if anonymous
  sees it too, argue sensitivity, not authorization.
- Same-tenant collaboration: B legitimately sees workspace objects.
  Kill: compare against the product's role matrix; test a private object
  inside the shared workspace, not a shared one.
- Cache serving: CDN/browser cache returns A1's response to A2. Kill:
  cache-busting parameter, fresh browser profile, check cache headers;
  if real, it is cache poisoning/keying, report as such.
- Session confusion: requests actually carried A1's cookie/token. Kill:
  identity endpoint in the same transcript, distinct cookie jars.
- Soft-delete / tombstone responses: 200 with empty or redacted body.
  Kill: marker must be present; status alone proves nothing.
- Eventual consistency: revocation works but lags. Kill: wait, retry,
  measure the window; report a bounded revocation delay, not a bypass,
  unless the window is effectively permanent.
- Plan/feature gating mistaken for authorization (or vice versa). Kill:
  equalize fixture plans where possible, note where impossible.
- Admin/support impersonation features working as designed. Kill: check
  whether the fixture actually holds an elevated role via invite defaults.
- Existence-only leak: error differs but no content. That is an oracle,
  severity low; do not dress it as data exposure.
- Self-IDOR: changing your own id to another of your own objects. No
  cross-principal effect, no finding, however odd the behaviour.

## 8. Severity & impact calibration

Rate the object and the boundary, not the verb alone:

- Critical/High: cross-tenant read/write of sensitive data (financial,
  health, credentials, API keys), admin function via BFLA, write access
  enabling account takeover (email, password, MFA, recovery settings),
  bulk export of another tenant.
- Medium: cross-user read of private but low-sensitivity content,
  single-object write without takeover path, share/revocation failure on
  private objects, predictable ids plus sensitive read.
- Low: existence oracle, metadata-only leak (titles, timestamps, counts),
  read of content the product treats as semi-public, stale access with a
  short bounded window.
- Informative/none: own-account-only, public data, ids unguessable and
  content non-sensitive with no oracle (still a code defect; expect
  informative and say so honestly).

Modifiers: enumeration feasibility (sequential ids raise, UUIDv4 lowers
but never zeroes), authentication required vs anonymous, number of
objects reachable per request (batch/export raises), write vs read,
revocation failure raises because the victim acted to cut access.
Do not claim "all users' data" from one canary unless the id scheme and
a second self-owned data point support the extrapolation; state the
inference as inference.

## 9. Chaining (what it combines with)

- IDOR read of password-reset tokens, API keys, or session data → account
  takeover. Prove the token works on your own fixture, then stop.
- Existence oracle + predictable ids → enumeration; the oracle alone is
  low, the pair is the finding.
- BFLA to admin invite/role endpoints → privilege escalation; chain
  ends at role change on your own fixture.
- IDOR on webhook/integration config → SSRF or secret disclosure; hand
  the SSRF leg to `pack-ssrf` proof standards.
- Stored XSS in an object only reachable via IDOR: two findings, linked,
  neither inflated by the other until both are proven.
- Mass assignment of ownership → object moves into attacker tenant, then
  normal access reads it; report the assignment as root cause.
- GraphQL alias/batch amplification of a single-object IDOR into bulk
  extraction; see `pack-graphql` for the amplification proof.
- Cache keying flaw + IDOR-shaped response → unauthenticated exposure;
  the cache bug is usually the higher-severity root cause.

Chain discipline: each link proven on fixtures, final impact demonstrated
once, no speculative third hop in the severity claim.

## 10. Remediation & retest verification

Expected fix shapes (name the one that matches root cause):

- Server-side ownership/tenant check on every object access, ideally in
  a shared authorization layer or scoped query (`WHERE id=? AND
  tenant_id=?`), not per-handler ad hoc checks.
- Deny-by-default function authorization for admin operations (BFLA).
- Indirect references bound to session/principal, short-lived signed
  URLs scoped to one object and one principal.
- Revocation that invalidates shares, tokens, and cached authorizations.
- Uniform not-found response for foreign and nonexistent ids to close
  the existence oracle.

Retest protocol: rebuild fixtures (new canaries, same roles), replay the
exact proof packet transcripts, then run the sibling matrix — other
verbs, other API versions, batch and export paths — because point fixes
routinely leave the twin route open. Confirm legitimate access still
works: owner read, shared-peer read, admin function. A fix that breaks
sharing is a regression to report, not a pass. Record fix version/date
and which cells were retested vs assumed.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: object type × verb/action × principal pair × surface
(web/mobile/API version/GraphQL). One row per cell; no row, no claim of
coverage.

States:

- `confirmed`: proof packet complete for that cell.
- `negative`: full workflow run — baseline, negative control,
  cross-principal, unauthenticated — with denial matching the
  nonexistent-id shape. A single 403 without controls is not negative.
- `oracle-only`: existence differential proven, content denied.
- `parked-fixture`: needs a role/tenant/plan you cannot self-provision
  in scope; name the missing fixture exactly.
- `parked-policy`: access works but intended sharing policy is unclear;
  needs program clarification, not more probes.
- `untested`: surface inventoried, experiments not run. Never merge
  into negative in summaries.
- `out-of-scope`: surface or verb excluded by program rules; cite rule.

Coverage summary must report counts per state and name the highest-risk
untested cells (exports, admin functions, cross-tenant writes) rather
than a single percentage. A class is "covered" only when every
inventoried object type has at least read+write cells resolved to
confirmed/negative/oracle-only, with parked cells listed by blocker.
