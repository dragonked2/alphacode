---
name: auth-session-playbook
description: Auth and session deep playbook — permission matrix construction, authorization replay matrix (capture privileged replay low-privileged and anonymous), alternative authentication channels comparison, password reset flow depth and host-header poisoning, server-side session death matrix, enumeration oracles, lockout scope. Procedure layer over hunt-auth-bypass, hunt-session, hunt-account-recovery, hunt-mfa, hunt-otp.
---

# AUTH/SESSION PLAYBOOK — MATRICES, NOT IMPRESSIONS

The class skills hold the payloads (hunt-auth-bypass, hunt-session,
hunt-account-recovery, hunt-mfa, hunt-otp, hunt-jwt, hunt-oauth,
hunt-saml-sso). This playbook is the procedure that turns them into
executed coverage: build the matrices first, then let the matrices
tell you what to fire. Identity must come from the session, never a
parameter — every test below hunts a place where it doesn't.

Fixtures before anything: two accounts per role that matters
(attacker/victim pair minimum), plus anonymous. Cross-user proof is
the finding; single-account weirdness proves nothing.

## 1. PERMISSION MATRIX — THE ORACLE, BUILT FIRST

Enumerate roles from UI, token/JWT claims, cookies, API responses.
Build the expected matrix before testing authorization:

```
function / object class     anon   user   user-B   admin
read own profile             deny  allow   deny    allow
read other's profile         deny  deny    deny    allow
change email                 deny  own     deny    ?
admin user list              deny  deny    deny    allow
export / bulk / report       deny    ?       ?       ?
```

Include the unglamorous rows: exports, PDFs, static files, search,
autocomplete, websocket messages, GraphQL mutations, old API versions.
Check granularity and least privilege while building: over-broad
roles, client-side role switching, role values the client supplies.
Every "?" cell is a test. Without this matrix, authZ results are
opinion; with it, every deviation is a finding with expected-vs-actual
already written.

## 2. REPLAY MATRIX — CAPTURE PRIVILEGED, REPLAY DOWN

Capture every interesting request as the highest-privilege fixture
you have. Replay each one as: lower role, peer user (other account,
same role), and anonymous. Diff status, body, and — for
state-changing requests — resulting state read back as the owner.

- Automate the sweep over captured traffic (httpflow sessions carry
  the cookies; hand-pasted curl loses them and the coverage with it).
- Hand-check state-changing replays; automation flags, you confirm.
- Horizontal (peer) and vertical (higher role) for every function
  AND every object. Object references hide in path, query, body,
  headers, cookies, filenames, second steps of multi-step flows,
  and static resources.
- Add an id parameter where none existed; swap in captured UUIDs
  (unguessable is not authorization — test with a known victim ID);
  try numeric neighbours; read AND write/delete/transfer variants.
- Secondary signals: 404-vs-403 existence leakage, error verbosity
  differences, timing. Note them; they chain.
- Property level: response fields beyond the role's need, and
  write-side mass assignment of protected fields (role, isVerified,
  balance, ownerId) on register/profile/update — proof is the
  privilege exercised afterwards, not the field accepted.

## 3. ALTERNATIVE CHANNELS — THE WEAKEST ONE IS THE REAL ONE

Inventory every channel that accepts the same credentials or issues
equivalent sessions: web login, mobile API, REST/GraphQL login,
legacy portal, partner SSO, admin portal, API keys, remember-me,
device-code, magic links. For each channel, measure against primary:

```
channel        lockout?  MFA?  password policy?  session lifetime?  revocation?
web            yes       yes   …                 …                  …
mobile API     ?         ?     ?                 ?                  ?
GraphQL login  ?         ?     ?                 ?                  ?
```

Classic failures: API login with no lockout and no MFA; legacy
portal accepting pre-policy passwords; SSO path skipping step-up;
refresh tokens that survive password change on one channel only.
Proof: same test account, counted attempts per channel, timestamps.
A channel you cannot test is a Blocked row with a reason, not silence.

## 4. RESET-FLOW DEPTH — RESET IS LOGIN, ATTACK IT LIKE LOGIN

Walk the full flow as an attacker who knows only an email address:

- **Enumeration parity**: reset response for existent vs nonexistent
  accounts — message, status, length, timing (medians over samples).
- **Token quality**: entropy/length, single-use (replay after use),
  expiry (replay after window), binding to account (token for A
  resetting B), predictability across issued tokens.
- **Host-header poisoning**: request a reset with attacker
  Host / X-Forwarded-Host; if the emailed link is built from the
  header instead of server config, the victim's click delivers the
  token to you. Proof: poisoned link received in a mailbox you
  control. Also check the link's Referer leakage to third parties
  on the reset page.
- **Flow integrity**: jump steps (set-password without token step),
  token in URL vs POST, session puzzling (pre-reset session state
  accepted as authenticated), MFA ordering (reset bypassing MFA,
  or MFA enrolment resettable without the factor).
- **Change-flow**: current password required, CSRF token validated,
  re-auth for sensitive changes, id-parameter change of another
  user's password/email (→ replay matrix), notification to old
  address, other sessions killed on change (→ §5).
- Security questions / backup codes / support proofing are
  password-equivalents: attempt limits, answer-space size, entropy.
  A 4-digit code space is 10,000 — if attempts are unbounded, that
  arithmetic is the finding, proven on your own test account.

## 5. SESSION-DEATH MATRIX — WHAT MUST KILL IT, VERIFIED BY REPLAY

Collect session IDs at every lifecycle stage, then replay each
should-be-dead ID after each killing event. One survivor is the
finding; name the event that failed to kill it.

```
event                    old ID replayed → must be rejected
login (fixation)         pre-auth ID after login
privilege change         pre-change ID after role/MFA/password change
logout                   ID after logout (fresh API call, not cached page)
password change/reset    all other sessions + remember-me + refresh
email change             sessions issued to old identity
role removal / disable   ID after demotion or account closure
idle / absolute timeout  ID after expiry window (server-side check)
"sign out everywhere"    every other device session
SSO single-logout        SP sessions after IdP logout
```

Also: caller-supplied session IDs adopted (parameter, planted
cookie from a subdomain — broad Domain scope is the enabler);
IDs in URLs (log/Referer leak surface); token structure sampled
(~50 IDs: counters, timestamps, embedded user/role, entropy shape);
cross-context acceptance (mobile token honoured by web, tenant A
token in tenant B); JWT equivalents — expiry, revocation story,
alg confusion, kid/jku injection (→ hunt-jwt). Cookie flags matter
through the attacks they enable, not as checklist findings: the
proof is always the server *accepting* a session it should reject,
with the lifecycle timeline attached. Negative control: a fresh ID
put through the same killing event that IS rejected — the contrast
locates the defect.

## 6. LOCKOUT & ENUMERATION MEASUREMENT

- Measure, don't assume: attempts to threshold, scope (per-account
  vs per-IP vs both — per-IP-only falls to rotation, per-account-only
  enables mass lockout of others), unlock mechanism strength, CAPTCHA
  enforced server-side and not reusable, limits on OTP/answers/reset
  tokens as well as passwords. Counted attempts, test accounts only,
  never lock real users.
- Enumeration oracles across login/register/reset/API: message,
  status, redirect, length, title, timing (hash skipped for missing
  users is a timing oracle). Repeatable discriminator or it is not
  a finding. Predictable username formats only matter combined with
  weak authN — say so in the report.

## COVERAGE ACCOUNTING

Rows ATHN-01..10, ATHZ-01..04, SESS-01..09, IDNT-01..05 in
wstg-coverage are this playbook's ledger. The matrices above are how
those rows get executed rather than sampled: permission matrix cells,
replay matrix cells, channel table cells, session-death cells. A cell
not executed is Blocked or N-A with a reason — never silently absent.
