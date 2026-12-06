---
name: hunt-privilege-escalation
description: Privilege escalation — role/tenant/user-to-admin transitions, mass assignment of role fields, token claim manipulation, forced role changes, vertical and tenant-crossing escalation. Must demonstrate the privileged action succeeding for the unprivileged actor.
---

# PRIVILEGE ESCALATION HUNTING

**Core:** Somewhere between "who the session says you are" and "what
this action checks", a role, tenant, or privilege decision trusts
input the caller controls. The class proves when the *privileged
action itself* succeeds for the unprivileged actor — not when a role
field merely looks changed in a profile response.

## DETECT — map the privilege model first

```
Actors:    anonymous, user A, user B (same tenant), user C (other
           tenant), the lowest privileged role the program offers
Actions:   list the actions each role may NOT do (admin reads,
           user management, billing, config, impersonation,
           cross-tenant reads) — these are the proof targets
Decisions: for each action, find where the check reads its answer:
           session claim, DB row, request field, token claim, header,
           cached permission set
```

Surfaces that historically carry the bug:

```
Registration / profile update accepting role, is_admin, plan,
  tenant_id, permissions, group fields (mass assignment)
Role-change endpoints that check the CALLER's role from the request
  body or a stale cache instead of the session
JWT/session claims editable client-side (role in a cookie, unsigned
  or weakly-signed claim, claim trusted from a header)
Invite flows: invite as viewer, accept as admin; invite token not
  bound to the invited role
Tenant switching: tenant_id from request, subdomain, or header
  trusted without a membership check
Support/impersonation features reachable by non-support roles
Downgrade-then-upgrade: remove own admin → re-add via a second path
API version skew: v2 checks the role, v1 (still live) does not
```

## INTERPRET

```
Role field changed in response, action still 403 → cosmetic; the
  check reads elsewhere. Record as observation, keep hunting.
403 on UI-hidden action via direct API call → the check may be
  client-side only: replay server-side before claiming anything.
Action succeeds but on own objects only → horizontal, not vertical;
  file under IDOR if another actor's object is reachable.
Works in one tenant, not another → per-tenant config skew; the
  vulnerable tenant is the finding's scope, named exactly.
```

## ESCALATE

1. Replay the privileged action as the low actor with each carrier
   varied one at a time: body field, claim, header, tenant selector.
2. Chain through state changes: self-update role → re-login (claims
   re-minted) → retry the action. Some checks read the token minted
   *before* the change.
3. Cross the tenant boundary with the same ladder: same-tenant
   escalation first (cleaner proof), then cross-tenant.
4. Where a role change needs approval, test the approval's own
   checks: can the requester approve, edit after approval, or race
   the state (pairs with `hunt-race`)?

## PROVE

The class requires the **privileged action succeeding for the
unprivileged actor** (findings-lifecycle §9): the action's own
response (an admin-only read returning data, a user-management call
returning success, a config change that persists on re-read), with
both actors named and the privileged baseline shown (the same action
as a real admin, and the same action failing for the low actor
*before* the escalation step — the negative control is the
before-state).
- A role label in a profile response without the action succeeding
  is an OBSERVATION.
- Stop at the first privileged action that proves the transition;
  do not exercise admin powers beyond the proof.

## BUDGET

Per privileged action: each carrier (body field, claim, header,
tenant selector) is tried once per actor, plus the re-login retry —
a bounded matrix of ≤ ~12 requests per action, written into the
test plan before firing. Stop the action when the transition is
proven or the matrix is exhausted; the matrix, not enthusiasm,
defines "tested" for the row.
