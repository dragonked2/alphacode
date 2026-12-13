---
name: wstg-coverage
description: WSTG coverage checklist — INFO CONF IDNT ATHN ATHZ SESS INPV ERRH CRYP BUSL CLNT APIT test rows with fail signals, minimum proof standards, and Passed Failed Blocked N-A states for the coverage ledger. Use to plan a hunt, audit coverage, or decide what remains untested; every row ends in a named state, never silence.
---

# WSTG COVERAGE — EVERY ROW ENDS IN A NAMED STATE

A class-level "tested auth" claim hides silent rows, and silent rows
are how whole families score zero. This checklist decomposes the hunt
into named tests (OWASP WSTG v4.2 IDs). Each row ends exactly one of:

```
Passed    control held under actual attack (name the attack)
Failed    finding (link the finding record)
Blocked   cannot run — reason + what unblocks it (account/tool/permission)
N-A       surface does not exist — reason (no DB → no SQLi; justify it)
```

"Complete" requires zero silent rows, especially ATHN/ATHZ/SESS/BUSL/
APIT. Unknown = not tested, never "probably fine". Record negative
results; coverage is claimed only from rows actually executed.

## BEFORE THE ROWS — TEN-MINUTE THREAT MODEL

Sketch entities, processes, data stores, trust boundaries. Run STRIDE
per element (Spoofing→authN, Tampering→integrity, Repudiation→logging,
Info-disclosure→confidentiality, DoS→availability, Elevation→authZ).
Keep only threats the architecture can actually have; each kept threat
becomes rows below, each dropped one justifies an N-A. Attack-tree the
top goals (account takeover, money out, admin) — trees expose chains
single tests miss. Design assumptions to attack: least privilege is
violated somewhere; controls are single-layer; error paths fail open;
secrets shipped to the client; one identity can make and approve.

Proof standard, every Failed row: test ID, exact request, response
diff vs control request, account/role used, minimal-impact evidence
(one record, redacted), business impact in one sentence, fix
direction. A status code alone is not proof; changed state or a
disclosed object you should not own is. Scanner output is a lead; a
reproduced request/response pair is a finding.

## INFO — BUILD THE MAP (feeds every later section)

- INFO-01 OSINT: dorks, archives, CT subdomains, public-code search.
  Fail: indexed backup/staging/leaked key/old endpoint still live.
  Proof: fetched live in-scope; secrets by type/location, never value.
- INFO-02/08 Fingerprint server+framework from ≥2 independent signals
  (banners, error shape, cookie names, asset paths). Version→CVE
  needs behaviour confirmation; backports false-positive.
- INFO-03 Metafiles: robots/sitemap/security.txt/.well-known. Fail:
  Disallow naming a sensitive path that answers without auth.
- INFO-04 Sibling apps: other paths, ports, vhosts. Fail: forgotten
  admin/app. Proof: live response identifying it.
- INFO-05 Content leakage: comments, JS bundles, source maps → hidden
  routes/keys. A key is a lead until its scope is checked.
- INFO-06 Entry-point inventory: every param (query/body/JSON/XML/
  multipart), hidden field, cookie, custom header. Flag
  client-trusted values: price, role, debug, isAdmin.
- INFO-07 Execution paths: walk each workflow as each role; coverage
  per path × role; note step order (feeds BUSL-06, SESS-08).
- INFO-10 Architecture: CDN/WAF/LB, third parties. Fail: origin
  reachable bypassing edge (test only if origin in scope).

## CONF — CONFIGURATION & DEPLOYMENT

- CONF-01 Component CVEs; exposed infra consoles (CI, dashboards,
  DB admins). Fail: exploitable version confirmed, or console open.
- CONF-02 Defaults/debug: sample apps, status/phpinfo/actuator/
  profiler endpoints. Fail: config/credentials disclosed in prod.
- CONF-03 Extension handling: sensitive extensions served as source.
- CONF-04 Backup/unreferenced files: .bak/.old/~/swp variants, site
  archives, .git/HEAD, .env. Proof: HEAD ref + one recovered file.
- CONF-05 Admin interfaces: guessed paths, JS-mined routes, tampered
  admin flags. Reachability is a lead; low-priv function is the
  finding (→ ATHZ-02).
- CONF-06 HTTP methods: test each verb directly; PUT/DELETE/TRACE,
  method-override headers, verb-based ACL bypass (403 GET, 200 other).
- CONF-07 HSTS + HTTPS redirect. CONF-08 legacy cross-domain policy.
- CONF-10 Subdomain takeover: dangling CNAME/NS + provider unclaimed
  response. Do not claim unless explicitly authorised.
- CONF-11 Cloud storage: anonymous list/read/write on found buckets;
  write only with permission, harmless file, clean up.

## IDNT — IDENTITY MANAGEMENT

- IDNT-01 Role definitions → **permission matrix** (function × role,
  expected allow/deny) built BEFORE authorization testing. The matrix
  is the oracle for ATHZ; without it authZ results are opinion.
- IDNT-02 Registration: verification strength, mass-account limits,
  identifier normalisation (+aliases, case, Unicode), mass assignment
  of role/isVerified fields. Proof: privileged state read back.
- IDNT-03 Provisioning: lower role creating/deprovisioning higher.
- IDNT-04 Enumeration: valid-vs-nonexistent user across login,
  register, reset, API — message, status, length, timing. Proof:
  repeatable discriminator; timing by medians, not one sample.
- IDNT-05 Username policy predictability — weak alone, say so.

## ATHN — AUTHENTICATION ★ (weakest channel defines real strength)

- ATHN-01 Credentials only over HTTPS, every credential exchange.
- ATHN-02 Default/predictable credentials: vendor defaults, seeded
  accounts, patterned initial passwords. Small known lists, authorised.
- ATHN-03 Lockout/rate limiting on EVERY credential check (password,
  OTP, answers, reset tokens): threshold, per-account vs per-IP scope,
  unlock strength, CAPTCHA server-side enforcement. Proof: counted
  attempts with timestamps on a test account; never lock real users.
- ATHN-04 Bypass: forced browsing logged-out, flipped client auth
  flags, login injection, JWT alg/verification flaws. Proof:
  protected data/action without valid credentials, control shown.
- ATHN-05 Remember-me: opaque server-side state; decode it — embedded
  credentials are critical. Expiry/rotation/invalidation checked.
- ATHN-06 Cache: no-store on sensitive pages; Back-after-logout;
  no credentials in URLs.
- ATHN-07 Password policy: length + breached-password blocking is the
  modern bar, not composition rules. MFA availability.
- ATHN-08 Security questions: guessable answers = password-equivalent
  or a finding; attempt limits checked.
- ATHN-09 Change/reset — attack like login, it is login: enumeration
  parity; token entropy/single-use/expiry; Referer leakage;
  **Host/X-Forwarded-Host poisoning** of the reset link; current-
  password + CSRF + re-auth on change; id-parameter change of another
  user's password. Proof: test account reset via the flaw, or
  poisoned link received in a mailbox you control.
- ATHN-10 **Alternative channels**: mobile API, REST/GraphQL login,
  legacy portal, partner SSO, admin portal — lockout/MFA/policy
  compared channel by channel against primary. Classic fail: API
  login with no lockout or MFA.
- MFA/OTP: attempt limits, reuse/expiry, step-skipping past the MFA
  step, backup-code entropy, step-up on sensitive actions.

## ATHZ — AUTHORIZATION ★ (capture privileged, replay low + anon, diff)

- ATHZ-01 Traversal/file-include on every file/template/lang/download
  parameter: plain/encoded/double-encoded/filter-bypass variants.
  Proof: content outside intended dir, minimal and redacted.
- ATHZ-02 Schema bypass: every IDNT-01 matrix cell executed, not
  sampled; static/exported files without checks included.
- ATHZ-03 Privilege escalation: role/flag values in body/cookie/token
  claims, mass assignment, trusted headers. Proof: privilege actually
  exercised after tampering, not just field accepted.
- ATHZ-04 IDOR/BOLA: two accounts; every object reference swapped,
  read AND write/delete; unguessable IDs are not a fix — test with a
  known victim ID. One record, redacted.
- Property-level: excessive response fields; write-side mass
  assignment. Function-level (BFLA): admin operations, GraphQL
  mutations, undocumented routes with normal tokens.

## SESS — SESSION MANAGEMENT ★ (walk the token life cycle)

- SESS-01 Token quality: sample many, decode structure, entropy;
  bar is opaque ≥128-bit CSPRNG or signed+verified.
- SESS-02 Cookie attributes on every Set-Cookie; broad Domain =
  subdomain cookie-tossing surface.
- SESS-03 Fixation: ID must rotate at login and privilege change,
  old ID invalidated. Proof: same ID before/after + session works.
- SESS-04 Exposure: tokens in URLs, GET logins, cacheable auth pages.
- SESS-05 CSRF: every state-changing request — token present,
  validated (remove/swap/replay), GET state changes, SameSite as
  defence-in-depth not sole defence. Proof: cross-origin PoC acting
  on a test account; note chain value (email change → ATO).
- SESS-06 Logout: server-side invalidation — replay old cookie after
  logout; remember-me/refresh revoked; SSO single-logout.
- SESS-07 Timeout: idle + absolute enforced server-side; replay
  after expiry. Long-lived tokens inventoried with lifetimes.
- SESS-08 Session puzzling: variables set by one flow (recovery,
  registration, multi-step) accepted as auth by another; break step
  order, jump to authenticated pages mid-flow.
- SESS-09 Hijack payoff: captured token replayed from another
  client; JWT equivalents — expiry, revocation, alg confusion,
  kid/jku injection, weak-secret cracking offline.

## INPV — INPUT VALIDATION (think sinks, not fields; blind ≠ safe)

- INPV-01/02 Reflected + stored XSS, context-aware; stored fields
  checked everywhere they render (lists, admin, exports, emails,
  filenames, logged user-agent). Proof: execution in victim context,
  not mere reflection.
- INPV-03 Verb tampering. INPV-04 Parameter pollution (first/last/
  concat semantics, WAF/app disagreement).
- INPV-05 SQLi/NoSQL/ORM: detect, classify, fingerprint, minimal
  proof (one row/version), stop. Login and second-order included.
- INPV-06/09 LDAP/XPath where those languages exist. INPV-07 XXE
  incl. SVG/DOCX carriers. INPV-08/10 SSI, SMTP CRLF where features
  exist (else N-A with reason).
- INPV-11 Code injection/LFI/RFI. INPV-12 Command injection, blind
  via sleep/OAST. Proof: output or unique callback.
- INPV-13 Overflow/format-string: native components only, else N-A.
- INPV-14 Second-order: plant markers via import/comment/upload;
  watch admin panels, batch jobs, PDF generators. Marker ledger.
- INPV-15 CRLF splitting; request smuggling behind proxies (careful,
  authorised, low volume).
- INPV-17 Host header reflected into links/emails/redirects/cache.
- INPV-18 SSTI polyglot probes; fingerprint engine before payloads.
- INPV-19 SSRF: prove blind with OAST first, then internal/metadata;
  IP encodings, redirects, rebinding, alternate schemes. Metadata
  access is critical — minimal read, then stop.

## ERRH / CRYP

- ERRH-01 Errors at every layer (malformed path/type/JSON, missing
  params, wrong method): read for DB errors/paths/versions; check
  fail-open — dependency error must deny, not allow.
- ERRH-02 Stack traces/debug pages. Pass state: generic error +
  correlation ID to user, detail to protected logs. Inverse: security
  events logged without secrets — too little logging is a finding.
- CRYP-01 TLS versions/ciphers/cert/mixed content. CRYP-02 Padding
  oracle on client-held encrypted state. CRYP-03 Cleartext sensitive
  data. CRYP-04 Weak algorithms, fast unsalted password hashes,
  ECB, reused IV, hard-coded keys, non-CSPRNG tokens. Secrets in
  code/history require rotation; deletion is insufficient.

## BUSL — BUSINESS LOGIC ★ (no scanner does this)

Prerequisite: INFO-07 workflow map + abuse case per workflow.
Requests are well-formed; the outcome is the bug. Bypass the UI.

- BUSL-01 Invalid data: negative/zero/huge quantity/amount/price,
  over-balance transfer, impossible dates. Proof: invalid state
  persisted and read back.
- BUSL-02 Forgeable requests: enum escalation, hidden debug/test
  flags, fields only other roles see.
- BUSL-03 Integrity: tamper client-held price/role/totals; mutate
  supposedly immutable records.
- BUSL-04 Races: N parallel copies of single-use actions. Proof:
  success count > allowed, final state read back. Idempotency-key
  replay vs fresh keys distinguished.
- BUSL-05 Use limits: exceed caps sequentially, cross-session,
  cross-account, concurrently.
- BUSL-06 Workflow circumvention: skip/repeat/reorder steps. Proof:
  end-state reached with a required step never performed.
- BUSL-07 Misuse defences: did the hunt's own enumeration/tampering
  trigger alerts, step-up, throttling? Silence is the finding.
- BUSL-08/09 Upload types + malicious uploads (→ upload-bypass-matrix).

## CLNT — CLIENT-SIDE (trace source → sink)

- CLNT-01 DOM XSS, CLNT-02 JS-execution sinks, CLNT-03 HTML
  injection, CLNT-05 CSS injection, CLNT-06 resource manipulation.
  Proof: execution/render in page context.
- CLNT-04 Open redirect incl. bypass spellings; OAuth chaining
  raises severity.
- CLNT-07 CORS: arbitrary/null/look-alike Origins on authenticated
  endpoints. Proof: cross-origin read of authenticated data from a
  PoC origin, not header presence.
- CLNT-09 Clickjacking: prove a real action survives framing.
- CLNT-10 WebSockets: Origin on handshake, authZ per message.
- CLNT-11 postMessage origin checks + sink safety; senders never `*`.
- CLNT-12 Browser storage: tokens in localStorage vs HttpOnly;
  cleared on logout. CLNT-13 XSSI/JSONP cross-origin reads.

## APIT — API ★ (spec first; shadow versions skip current controls)

GraphQL: introspection/Playground exposure, field-suggestion leakage,
per-resolver BOLA/BFLA, injection via arguments, bounded depth/alias
probes, batching defeating per-request rate limits (proof: counted
operations accepted in one request vs stated limit).
Any API: BOLA/BFLA per endpoint, broken auth incl. token
expiry/revocation, property-level exposure + mass assignment,
resource-consumption limits, business-flow abuse, SSRF, verbose
errors/CORS, inventory (shadow/deprecated versions, old mobile APIs),
unsafe consumption of third-party data. Method/content-type matrix
per endpoint; version-downgrade authZ retest; list-vs-detail field
diff; error-verbosity enumeration.

## LEDGER DISCIPLINE

Fill rows as you execute, not from memory at the end. A Failed row
links its finding; a Blocked row names its unblock condition and is
revisited when it clears; fixes are verified by replaying the
original PoC, not by reading release notes. Secrets are referenced
by type/location, never value; evidence redacted; test data cleaned
up where created.
