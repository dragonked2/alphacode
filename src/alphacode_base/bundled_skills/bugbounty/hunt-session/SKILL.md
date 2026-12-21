---
name: hunt-session
description: Session management — session fixation, session lifecycle, token rotation on privilege change, idle/absolute timeout, logout invalidation, concurrent sessions, cookie scope and flags as they affect the session. Must demonstrate the session state the server accepts, never a cookie's mere presence.
---

# SESSION MANAGEMENT HUNTING

**Core:** A session is a server-side state machine wearing a cookie
as its handle. The bugs live in the transitions: a session id the
server accepts *before* authentication (fixation), one that survives
the events that should kill it (logout, password change, privilege
change), one whose handle leaks or is predictable enough to take
over. The class proves by showing the server **accepting** the
session in the state it should have rejected.

## DETECT — the session lifecycle map

Draw the lifecycle before probing: issuance → pre-auth state →
login → privilege changes → idle → logout → password change →
account closure. At each transition ask: does the session id change,
does the old one die, what is still accepted?

```
ISSUANCE    Is a session id set before login? Is a caller-supplied
            id adopted (GET/POST parameter, cookie planted by a
            subdomain, id from an unauthenticated endpoint)?
LOGIN       Does the id rotate at authentication? (Fixation lives
            in the gap: pre-auth id still valid post-login.)
PRIVILEGE   Role change, MFA completion, password change, email
            change: does the id rotate, do OTHER sessions die?
LOGOUT      Does logout invalidate server-side, or only clear the
            cookie client-side? Replay the old id after logout.
TIMEOUT     Idle and absolute lifetimes: is either enforced
            server-side, or only by a client-side timer?
CONCURRENT  Are multiple sessions allowed? Should they be (the
            program's model decides — note, don't assume)?
COOKIE      Scope (Domain/Path), Secure, HttpOnly, SameSite — the
            flags matter through the attacks they enable (pairs
            with hunt-xss / hunt-csrf), not as a checklist finding.
PREDICTION  Sample many ids: length, entropy shape, embedded
            counters/timestamps/user ids. Sequential or
            timestamp-derived ids are a takeover, not a curiosity.
```

## INTERPRET

```
Pre-auth id accepted but rotated at login → fixation is dead;
  record tested-not-vulnerable for fixation, keep the map for the
  other transitions
Old id works after logout in a cached page only → verify against a
  fresh API call; caches lie in both directions
Id in URL accepted → the leak surface (logs, Referer) is the
  finding's impact path; the acceptance is the bug
Concurrent sessions allowed → usually by design; a finding only
  when a security event (password change, "sign out everywhere")
  fails to kill the others
```

## ESCALATE

1. **Fixation, end to end:** obtain/plant an id as the attacker →
   have the victim flow log in with it (your own second account as
   the victim) → use the id as the attacker. All three steps or it
   is a candidate.
2. **Zombie sessions:** collect ids at each lifecycle stage, then
   replay every dead-should-be id after each killing event (logout,
   password change, role removal, account disable). One survivor is
   the finding; name the event that failed to kill it.
3. **Cross-context:** ids accepted across tenants/subdomains, an id
   from the mobile API honoured by the web app (and vice versa),
   remember-me tokens that outlive the session they extend (pairs
   with `hunt-mfa`).

## PROVE

The record shows the **server accepting the session it should have
rejected**: the authenticated response (whose account, which action)
obtained with the fixated / undead / predicted id, with the
lifecycle timeline (when the id was issued, what event should have
killed or rotated it, when it was replayed). Both actors named when
fixation crosses accounts. Negative control: a fresh id put through
the same killing event that *is* rejected — the contrast locates
the defect. Cookie-flag observations without an acceptance proof
are hardening notes, not findings.

## BUDGET

Per session surface: each lifecycle transition gets its probe set
once per actor pair (attacker/victim, or self across two browsers).
Sampling for prediction is capped at ~50 issued ids. Stop when one
transition's acceptance is proven — the lifecycle map, not volume,
is the coverage: every transition row is either proven, tested-not-
vulnerable, or explicitly untested.

## PROOF TAG

File the acceptance proof with
`proof_artifact:cross_actor_object` (fixation across accounts, both
actors named) or `proof_artifact:privileged_action_by_unprivileged`
(an undead session performing an authenticated action). The class
table in findings-lifecycle §9 requires one of the two; a timeline
in prose without the tag downgrades to an observation.
