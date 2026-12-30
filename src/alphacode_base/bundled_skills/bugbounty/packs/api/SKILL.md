---
name: pack-api
description: API decision pack — prove authorization, object-level access, and mass-assignment boundaries across versions and clients, or close them with two-account controls.
---

# Pack: API (decision layer)

Companion to `hunt-api`, which catalogs API attack surface. This pack
decides whether the API enforces authorization per object, per field,
and per function — consistently across versions, clients, and
transports. The method is boring on purpose: two accounts, baseline
requests, one boundary varied at a time. Most API findings are lost
to sloppy controls, not missing payloads.

## 1. Scope & safety gate

- Authorized scope; accounts, tenants, API keys you own. Every
  cross-account experiment targets your second account's objects.
- No enumeration sweeps against production id spaces. Predictability
  is assessed from ids issued to your own accounts (sequence,
  entropy, structure), not by walking strangers' ids.
- Rate discipline: respect documented limits; rate-limit absence is
  observed within a small pre-planned burst on your own account, not
  by load testing. Availability is out of scope.
- Destructive verbs (DELETE, bulk operations) are proven on objects
  you created for the purpose, in your tenant, and recreated after.
- Data minimization: if a probe returns another user's record, stop,
  record metadata (endpoint, timestamp, field names — not values),
  and disclose. Field names prove exposure class without harvesting.
- Stop conditions: responses containing others' data, bulk-export
  behavior triggered unintentionally, or keys/tokens of other
  tenants appearing anywhere.

## 2. Threat model & invariant

APIs expose objects and functions directly; the client is attacker-
controlled, so every check the UI performs must be repeated server-
side. Three authorization invariants, tested independently:

> (a) Object-level: an account can access only objects it owns or is
> granted, on every endpoint that names an object.
> (b) Function-level: an account can invoke only functions its role
> permits, including admin/ops functions reachable by guessing routes.
> (c) Field-level: an account can read/write only fields its role
> permits; extra fields in requests are ignored, not bound
> (mass assignment), and sensitive fields are absent from responses.

Plus consistency invariants: the same rules on every API version,
mobile/web/partner clients, GraphQL vs REST twins, and batch/bulk
endpoints; authentication required where the UI implies it; errors
that do not leak object existence across boundaries where that
matters.

Failure shapes map to invariants: BOLA/IDOR (a), broken function
authorization (b), mass assignment / excessive data exposure (c),
and version/client divergence (consistency).

## 3. Surface inventory

Build the inventory from traffic, docs, and client bundles:

- Endpoint catalog: method, path, object types named, role required
  as documented, version, client(s) using it.
- Object id formats per type, from your own objects: sequential,
  UUID, slug, composite — and whether ids are scoped per tenant.
- Field catalog per object: writable fields from legitimate requests,
  read fields from responses, sensitive fields (role, balance,
  flags, internal notes) whose writability would matter.
- Function catalog: admin/ops endpoints referenced in bundles, docs,
  or error messages; feature-flagged or partner-only routes.
- Bulk/batch/export endpoints and their per-object checks.
- Auth mechanisms per surface: session cookie, bearer token, API
  key, signed requests — and whether keys carry scopes that are
  enforced.
- Deprecated versions still responding; GraphQL schema surface if
  present (hand query-structure specifics to `hunt-graphql`, keep
  authorization verdicts here).

Rig: accounts A and B in separate tenants (or same tenant, different
roles, as the product dictates), each with canary objects containing
unique marker values, plus a low-privilege and, if available, an
admin account you control for function-level comparison.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** A reads/writes A's canary object via each
   endpoint; B does the same with B's. Capture request shapes and
   field sets.
2. **Object-level cross-access.** As B, request A's object id on read
   endpoints. Then write endpoints (mildest reversible field), then
   delete-shaped endpoints only on a disposable canary. Each verb is
   a separate verdict; read-only BOLA and write BOLA differ.
3. **List/search scoping.** As B, list/search with filters naming A's
   tenant/owner values; check whether scoping is server-enforced or
   merely a client-supplied filter B can change.
4. **Function-level.** As low-privilege account, invoke admin/ops
   functions observed from your admin account, against your own
   tenant's objects. Effect read-back decides.
5. **Mass assignment.** As A, update A's object adding fields not in
   the legitimate request: role/privilege flags, owner/tenant id,
   balance/status fields, verified flags. Read back as A and as B
   (ownership transfer check). One field per request for attribution,
   starting with the most sensitive plausible field.
6. **Excessive data exposure.** Compare response field sets against
   what the client displays; sensitive fields present in API
   responses to low-privilege accounts are exposure even if the UI
   hides them. Judge by field sensitivity, not mere extra fields.
7. **Version/client divergence.** Repeat steps 2–5 on older API
   versions, mobile endpoints, and GraphQL twins. A boundary that
   holds on v2 and fails on v1 is a finding with v1 as the surface.
8. **Batch/bulk consistency.** Bulk read/update/export naming a mix
   of A's and B's canary ids as B; per-object checks must apply
   inside the batch.
9. **Auth absence and key scope.** Unauthenticated calls to
   authenticated endpoints; scoped API key used outside its scope
   against your own objects.
10. **Existence oracle.** Nonexistent id vs A's id as B: differing
    errors leak existence; record as its own low-severity line unless
    chained with predictable ids.

Decision rule: confirmed requires effect on your canary objects
across the boundary (read of A's marker as B, state change read back
as A, field value changed), with same-account controls on record.

### Edge cases that change the verdict

- **Nested object creation:** creating a child object with a foreign
  parent id (your other account's project/workspace) is object-level
  escape even when direct reads are guarded.
- **Soft-delete visibility:** deleted canaries still readable or
  restorable by the other account indicate scoping applied to lists
  but not to direct access.
- **Search index lag:** search results exposing your other account's
  canary after permissions change is a scoping failure with a timing
  component; record delay, do not excuse it as eventual consistency
  without a stated bound.
- **Webhook/callback registration:** registering callbacks for events
  on objects you do not own converts read-escape into push delivery;
  test with your canary object and your listener.
- **Import endpoints:** bulk import assigning owner/tenant from file
  contents rather than session is mass assignment at scale; test
  with a two-row file naming your accounts.
- **GraphQL node interface:** global-id node lookups often bypass
  per-type authorization; your canary ids through the node field are
  a required cell in the matrix when GraphQL exists.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are request variations against your canaries; families name
the boundary varied.

- **Foreign object id:** B requests A's canary id, per verb.
- **Scope-filter tamper:** owner/tenant filter values swapped between
  your accounts in list/search.
- **Privileged function call:** admin-shaped request from
  low-privilege session, own-tenant target.
- **Extra-field binding:** role/owner/status fields added to a
  legitimate update of your own object.
- **Nested-object assignment:** related-object fields (owner object,
  plan object) supplied inline where only an id is legitimate.
- **Version replay:** the winning or baseline request replayed
  against older versions/other clients.
- **Mixed-batch:** bulk request mixing your two accounts' ids.
- **Unauthenticated / out-of-scope key:** no auth, and scoped key
  beyond scope, against your objects.

Out of bounds: id enumeration beyond your issued ids, bulk export of
real data, destructive verbs on non-disposable objects, and
rate-limit exhaustion tests.

## 6. Proof packet

- Rig: accounts, tenants/roles, canary objects and markers.
- Baseline requests per endpoint with field sets.
- Per-boundary verdicts: exact varied request, response, and effect
  read-back from the owning account.
- Consistency matrix: endpoint × version/client × verdict, so a
  v1-only failure is unmistakable.
- Exposure statement: field names exposed (not values of others'
  data, which you did not collect), object classes reachable argued
  from id format and scoping behavior.
- Cleanup: disposable canaries deleted/recreated, field changes
  reverted, keys revoked if created.

## 7. False-positive guards

- **Public objects:** profiles/listings intended public are not BOLA;
  verify product intent and whether private fields ride along.
- **Shared/collaborative objects:** access via legitimate sharing is
  design; test with accounts sharing nothing.
- **404 vs 403:** either can be correct; the finding is data/effect,
  not status-code aesthetics. Existence-oracle claims need the
  differential, stated modestly.
- **Extra fields ignored:** mass assignment requires read-back of a
  changed value; a 200 response echoing your input is not binding.
- **Admin function reachable but effect-free** for low-privilege
  (server checks inside) is a control working; judge by effect.
- **Deprecated version returning errors** is not divergence; it must
  actually serve the boundary failure.
- **Your own data in export** is the feature; cross-account canaries
  in the export are the finding.

## 8. Severity & impact calibration

- **Critical:** cross-tenant read/write of sensitive objects,
  function-level admin access from low privilege, mass assignment of
  role/owner, bulk export escaping scoping.
- **High:** same-tenant cross-user object access to private data,
  write BOLA on important objects, scoped-key scope escape.
- **Medium:** read BOLA on low-sensitivity objects, excessive field
  exposure without cross-account access, existence oracle with
  predictable ids.
- **Low:** extra non-sensitive fields, oracle without predictability,
  version divergence on cosmetic endpoints.
- Calibrate on data sensitivity and tenant boundary, discounted by
  required privilege; do not multiply severity by hypothetical
  record counts you did not observe — argue reachability from id
  format and scoping evidence instead.

## 9. Chaining

- **BOLA + predictable ids → mass exposure:** argued from your ids'
  structure; enumeration itself is not performed.
- **Mass assignment → privilege escalation:** role field bound on
  self-update; session/role read-back completes the chain on your
  account.
- **Excessive exposure → targeted attacks:** leaked internal fields
  (emails, flags, ids) enabling other classes; name the enabling
  field, hand the follow-on to its pack.
- **Function-level + CSRF:** admin functions forgeable cross-site;
  cross-reference `pack-csrf`.
- **Version divergence → bypass of fixed boundary:** report the
  unfixed twin as the finding, with the fixed version as evidence of
  intent.

## 10. Remediation & retest verification

Expected fixes: server-side object authorization on every endpoint
(including batch internals); function authorization by role;
allowlisted writable/readable fields per role; consistent enforcement
across versions/clients or retirement of old versions; scoped keys
enforced; uniform not-found behavior where existence matters.

Retest protocol:

1. Baselines still work for both accounts.
2. Cross-access probes rejected per verb, with no marker leakage.
3. Mass-assignment fields ignored or rejected, read-back unchanged.
4. Version/client matrix re-run — every cell, not just the fixed one.
5. Mixed-batch contains only caller's objects.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-object-escape` | Foreign canary read/written across boundary | Two-account proof |
| `confirmed-function-escape` | Privileged function effected by low role | Effect read-back |
| `confirmed-mass-assignment` | Extra field bound and persisted | Field read-back |
| `confirmed-exposure` | Sensitive fields in low-privilege responses | Field catalog diff |
| `divergent-version` | Boundary holds on one version/client, fails on another | Consistency matrix |
| `boundaries-hold` | All probes rejected with controls | Per-boundary negatives |
| `public-by-design` | Object/fields intended public | Product evidence |
| `untested` | Endpoint inventoried, no probes | — |

Close the class when every endpoint × version cell has a state;
testing the current web client alone does not close the API.
