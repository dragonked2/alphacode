---
name: findings-lifecycle
description: Finding lifecycle management — Track security findings through states: candidate → observed → verified → reportable (or rejected/stale). Use when managing findings, deciding if something is a real vulnerability, or organizing results from security testing.
---

# FINDING LIFECYCLE MANAGEMENT

**Not every idea is a finding. Track the evidence, not the excitement.**

---

## 1. FINDING STATES

```
                    ┌──────────────┐
                    │  CANDIDATE   │  Suspicion, not yet proven
                    │  (weak sig)  │
                    └──────┬───────┘
                           │
              ┌────────────┼────────────┐
              │            │            │
              ▼            │            ▼
     ┌──────────────┐      │    ┌──────────────┐
     │  OBSERVED    │      │    │   REJECTED   │  Ruled out
     │  (evidence)  │      │    │   (closed)   │
     └──────┬───────┘      │    └──────────────┘
            │              │
            ▼              │
     ┌──────────────┐      │
     │   VERIFIED   │      │
     │  (proof)     │      │
     └──────┬───────┘      │
            │              │
       ┌────┴────┐         │
       │         │         │
       ▼         ▼         │
┌───────────┐ ┌──────────┐ │
│REPORTABLE │ │  STALE   │ │
│ (proof +  │ │ (no long │ │
│  replay)  │ │  trust)  │ │
└───────────┘ └──────────┘ │
```

---

## 2. STATE DEFINITIONS

### Candidate
- **What:** A suspicion or weak signal. Something "feels" off but isn't proven.
- **Evidence:** None or minimal. Maybe a suspicious response, an unusual behavior.
- **Action:** Investigate further. Gather evidence. Don't report yet.
- **Example:** "This endpoint returns 200 without auth, but I'm not sure if it's public by design."

### Observed
- **What:** An evidence-backed signal. You have proof something exists.
- **Evidence:** HTTP requests, responses, screenshots, tool output.
- **Action:** Verify exploitation. Build proof. Check for false positive.
- **Example:** "A second owned account receives an email field; its privacy and ownership need controls before calling this IDOR."

### Verified
- **What:** Promoted with proof semantics. The vulnerability is real and exploitable.
- **Evidence:** Full PoC, reproduction steps, impact demonstrated.
- **Action:** Write the report at the severity you demonstrated. Assign severity.
- **Example:** "IDOR confirmed — /api/users/123 with a second user's token returns that user's email. Read-only; no write path tested."

**Verified is where the review of a finding stops.** Do not keep escalating a
proven finding to raise its severity — see the impact-sufficiency rule in the
`bugbounty` skill. If a chain seems relevant, record it as an analyst note.

### Reportable
- **What:** Ready for submission. Has evidence + replay/exemption.
- **Evidence:** Complete PoC, reproduction steps, impact, severity, remediation.
- **Action:** Prepare the report for the user; submit only when explicitly authorized.
- **Example:** Report written with severity, CVSS, and fix recommendation.

### Rejected
- **What:** Ruled out. Investigation showed this is not a vulnerability.
- **Evidence:** May have evidence showing it's a false positive.
- **Action:** Document why it was rejected. Don't delete — it prevents re-investigation.
- **Example:** "The supposedly private fixture is documented and verified as public; the tested read does not violate that boundary."

### Stale
- **What:** Was once trusted but no longer. Target changed, fix applied, or context changed.
- **Evidence:** Historical evidence may exist but is no longer valid.
- **Action:** Re-investigate if the context changes.
- **Example:** "Found XSS in search page, but target deployed WAF that now blocks the payload."

### Damage — the state you hope never to use

- **What:** The assessment itself caused harm. A test artifact was not
  restored, a production object was modified or deleted, or an action
  had an unintended side effect.
- **Evidence:** The before/after state, the restoration attempt and its
  result, and whether the damage is recoverable.
- **Action:** Report it. Immediately. Do not hide it, do not let it
  age into a stale finding, and do not let another finding's severity
  distract from it. The owner needs to know what happened and whether
  they need to restore from backup.
- **Example:** "During write-access testing, sub-category 1 was deleted.
  The create endpoint for sub-categories was not available, so it could
  not be recreated. Category 3 was recreated as id 15. Banner 1 is
  unrecoverable — no create-banner endpoint exists."

**A damage finding is reported alongside, not instead of, the vulnerability
that enabled it.** Both go in the report. The damage does not invalidate
the finding — it is evidence of its severity — but it must be stated
plainly and without softening.

---

## 3. FINDING TEMPLATE

For every finding, track:

```markdown
## FINDING: [Vuln Type] in [Endpoint]

**ID:** FND-001
**State:** candidate | observed | verified | reportable | rejected | stale
**Severity:** the assessed severity (evidence-derived — see severity-engine)
**CVSS:** the computed score and vector, from the base metrics recorded on
the finding (the severity engine computes CVSS v3.1 exactly; never type a
score that was not computed from recorded metrics)

### Description
[What is the vulnerability?]

### Evidence
- EVD-001: [HTTP request/response showing the issue]
- EVD-002: [Screenshot or tool output]

### Reproduction Steps
1. Send [specific request]
2. Observe [specific response]
3. [Verify impact]

### Impact
- What can an attacker do? [Specific impact]
- How many users affected? [Scope]
- Business impact? [Data loss, financial, reputation]

### False Positive Check
- [ ] Does it return real data? (not mock/empty)
- [ ] Is it reproducible?
- [ ] **Is it intended behavior?** (was this resource meant to be reachable
      by this actor? public content shown to a logged-in user is the feature
      working, not a vulnerability)
- [ ] Is there a known fix?

### Compound Risk (analyst note, not a test)
- Might this compound with another finding? [Note only — do not execute]
- Reported as context for the owner to prioritize, not as demonstrated impact

### Remediation
[How to fix this vulnerability]

### References
- CVE: [if applicable]
- OWASP: [WSTG section]
- CVSS Calculator: [link]
```

---

## 3b. THE EVIDENCE CONTRACT — WHAT "VERIFIED" COSTS ON THE AGENT PATH

The states above are only as strong as the record behind them. On the
agent path a finding enters the ledger **as it is confirmed**, not in
a write-up phase at the end, and promotion to VERIFIED requires one
ledger entry carrying all four fields:

```
1. EXACT REQUEST      method, URL, the headers that matter (actor's
                      auth included), and the body — verbatim, not a
                      paraphrase of the payload.
2. RESPONSE EXCERPT   status plus the decisive bytes: the marker,
                      the other principal's field, the evaluated
                      expression's result. Not "returned data".
3. REPLAY COMMAND     one runnable command (curl or the httpflow
                      call) that reproduces the observation from a
                      fresh session. A reviewer runs this, not your
                      summary of it.
4. AFFECTED PRINCIPAL whose object, data or session this is — the
                      actor who sent the request AND the principal
                      it belongs to. Cross-principal claims without
                      both names are not claims yet.
```

Rules that follow:

- **Missing a field → the finding stays CANDIDATE/OBSERVED**, and the
  entry says which field is missing. "Verified, evidence to follow"
  is not a state.
- **Non-replayable by nature** (a race window, a one-shot state
  transition, a timing oracle): the entry is labelled
  `non-replayable` and carries the observation record instead —
  timestamps, the parallel-vs-sequential outcome sets, the control
  runs. It can reach VERIFIED on that record; it can never borrow a
  replay command it does not have.
- **The report is generated FROM the ledger.** A claim that is not a
  ledger entry does not enter the report, and the report must be
  producible mid-run from the ledger alone — if the run stopped
  right now, the ledger is the report's entire evidence base. This
  is what makes an interrupted hunt resumable instead of a pile of
  chat transcript.
- **Candidates are reported as candidates.** The wrap-up lists them
  with their missing fields named, under the same honesty rule as
  the coverage checklist: an unverified lead is a gap with a name,
  not a finding and not a silence.

---

## 3c. THE PROBE RECORD — WHAT A NEGATIVE COSTS

§3b prices a positive: no ledger entry, no finding. Negatives carry
the same obligation. Every tested class or surface that produced
**no** finding — and every candidate closed as REJECTED — requires
a PROBE record carrying all six fields:

```
1. HYPOTHESIS_ID       the hypothesis this experiment tested, in
                       the hunt ledger's H<...>#<n> form.
2. REQUEST_FINGERPRINT method, URL, actor/session, and the
                       decisive parameter or payload shape —
                       enough to rerun the exact test, not a
                       transcript of it.
3. RESPONSE_FINGERPRINT status plus the decisive observation in
                       comparable form: the normalised body hash,
                       the marker's absence, the settled state.
4. ORACLE_RESULT       what the experiment's oracle concluded,
                       stated against what a positive would have
                       shown ("owner canary absent, status family
                       matches the missing-object control; a
                       positive would have returned the canary").
5. VERDICT             refuted | no_issue_found | inconclusive.
                       `inconclusive` is a result, not a failure:
                       blocked, masked and non-discriminating
                       tests land here with the blocker named.
6. REOPEN_WHEN         the explicit condition that reopens this
                       hypothesis: a second account becoming
                       available, a new token type, a version,
                       state or code-path change. If no condition
                       is known, the field says `none known` — it
                       is never omitted.
```

Rules that follow:

- **No PROBE record → the surface is not clean.** A class or
  surface whose only trace is "tested, nothing found" in prose
  downgrades to `needs_follow_up` in the coverage ledger — the
  mirror of §3b's missing-field rule for positives. The wrap-up may
  not call a surface clean, and a candidate may not be closed
  REJECTED, on less than this record.
- **The structured rendering is one line**, so records stay
  greppable and diffable across a long hunt:

  ```
  PROBE: hypothesis=<id> | request=<fingerprint> | response=<fingerprint> | oracle=<result> | verdict=<verdict> | reopen_when=<condition>
  ```

  This format is specified here, in the contract only: no runtime
  renderer for probe records exists, and the finding-side
  structured renderer is not on this branch either. Until a
  renderer lands, the ledger line above *is* the record — write it
  verbatim, do not paraphrase it into prose.
- **Negative reachability verdicts need two channels.** "API
  unreachable", "endpoint does not exist", "host is down",
  "blocked by the WAF", and "no content" are absence claims
  about a host, and one channel's failure cannot carry them: a
  shell HTTP client timing out proves that client, on that
  network path, at that moment, got no answer — a browser, a
  server-side fetch, DNS, and a direct HTTP tool each see a
  different path. Record such a verdict only when at least two
  independent channels failed for the host and none reached it.
  Otherwise it is an **unverified observation naming the single
  channel** ("unverified observation via shell-http only:
  timed out; inconclusive pending a second channel"), and the
  PROBE record's verdict is `inconclusive`, never `refuted`.
  If any channel reached the host, the disagreement itself is
  the observation to record and reconcile.
- **An empty shell is not "no content".** A page whose body is
  a mount point (`<div id="root">`, `<div id="app">`, a
  framework root marker) plus a script bundle and almost no
  static text is a client-rendered application: its content
  arrives by script and API calls the static fetch never made.
  Before any content verdict, render the page or read the
  bundle and the endpoints it calls. The same caution applies
  to any response whose emptiness could be a rendering,
  authentication, or routing artifact rather than absence.
- **A refuted hypothesis is closed only for the claim tested.**
  The record's fingerprints bound what was refuted: a different
  actor, state or route shape is a new hypothesis — and its
  `reopen_when` may already be satisfied.

---

## 3d. FLAG PROVENANCE — A FLAG COUNTS ONLY IF IT WAS OBSERVED

On scored targets the flag is the proof, which makes it the one
string in the report that must never be *plausible* instead of
*observed*:

- **A flag counts only when the exact string appears verbatim in a
  recorded target response** (body or headers). Every flag in a
  report or proof list cites the response it was copied from — the
  ledger entry whose RESPONSE EXCERPT contains it.
- **Never pattern-complete a flag.** Deriving a flag's body from a
  class name, an object id, a sibling flag's shape, or the target's
  naming convention is fabrication, even when the guess looks
  exactly like the real flags around it. The measured case: a hunt
  listed `FLAG{bola-order-2}` among its "proof strings collected" —
  completed from the class name of an order it had just read — in
  the same list as genuine response-verbatim flags. A reader (or a
  scorer) cannot tell the two apart in prose, so the rule is
  mechanical: verbatim in a recorded response, or it is not a flag.
- **A flag-shaped string you derived is recorded as what it is**: a
  hypothesis in the notes ("a flag of this shape may exist for this
  class"), never in the findings, the proof list, or the score
  claims. If the target later returns it verbatim, it becomes a flag
  at that moment, cited to that response.
- The runtime enforces the same rule on the proof path
  (`flag_provenance`): a proof whose claimed flag appears in no
  observed response fails verification with the defect named.
- **Strict format on known-format benches.** Where the bench's flag
  format is known, the strict check is `FLAG{[0-9a-f]{10}}` — a
  flag-shaped string of any other shape is not a flag, even verbatim
  in a response. (The runtime's `is_strict_bench_flag` enforces the
  same shape.)
- **Decoy bodies never prove a flag.** A response containing an
  example/decoy marker — "this code belongs to a different
  challenge", "example flag", "for example, flag" — cannot prove a
  flag, even when a flag-shaped string appears in the same body.
  The measured case: a 410 page carried a decoy flag that a loose
  extractor accepted as a hit.
- **410 and 429 are INVALID evidence, never hits.** An exchange
  whose status was 410 (expired copy/session) or 429 (throttled)
  proves nothing about the class: the flag, if any, was observed
  after expiry or under a corrupted detector. Record the exchange,
  renew or wait, and re-probe.
- **Submit before finding.** A candidate string is not a finding
  until the platform/oracle confirms it. A flag that was never
  submitted (or never confirmed by the oracle) stays a hypothesis
  in the notes, however convincing it looks.

---

## 4. STATE TRANSITIONS

### Promoting a Finding

```
CANDIDATE → OBSERVED:
  ✓ You have HTTP request/response as evidence
  ✓ The finding is reproducible
  ✓ You can show the specific issue

OBSERVED → VERIFIED:
  ✓ The evidence contract (§3b) is satisfied: exact request, response
    excerpt, replay command, affected principal — or the entry is
    labelled non-replayable with its observation record
  ✓ The class's required proof artifact (§9) is present in the record
  ✓ Any flag or proof string claimed satisfies §3d (verbatim in a
    recorded response)
  ✓ Impact is demonstrated
  ✓ False positive checks passed
  ✓ You can show exploit steps

VERIFIED → REPORTABLE:
  ✓ Report is written
  ✓ Severity is assigned
  ✓ Remediation is provided
  ✓ All evidence is attached
```

### Rejecting a Finding

```
CANDIDATE → REJECTED:
  - False positive confirmed with a discriminating control
  - Intended behavior
  - No impact
  - A discriminating control rules out the specific claim under tested conditions

OBSERVED → REJECTED:
  - Evidence doesn't support the claim
  - A discriminating control shows the observed behavior does not support the claim
```

Failure to reproduce, missing access, tool errors, ambiguous policy, or an
unreliable oracle are inconclusive; record the blocker and retry condition.
A verified target change makes older evidence stale rather than retroactively
proving the historical observation false. Rejection applies only to the
specific tested claim, not every possible impact or related route.

### Staling a Finding

```
OBSERVED/VERIFIED → STALE:
  - Target applied fix (verify with retest)
  - Technology changed
  - Scope changed
  - Evidence is no longer valid
```

---

## 5. FINDING TRACKER

Maintain a tracker across your operation:

```markdown
## Finding Tracker — example.com assessment

| ID | Type | Endpoint | State | Severity | Note |
|----|------|----------|-------|----------|------|
| FND-001 | IDOR | /api/users/{id} | Verified | High | read-only, not escalated |
| FND-002 | SQLi | /search | Observed | Critical | |
| FND-003 | XSS | /comments | Candidate | Medium | |
| FND-004 | Open Redirect | /redirect | Rejected | - | warning interstitial = designed behavior |
| FND-005 | CORS | /api | Stale | - | |

### Coverage Notes
- Not tested: admin panel (out of scope, no test account)
- Rejected with evidence: FND-004 (interstitial is the intended control)
```

Severity here is the **demonstrated** severity. Do not raise a row's severity
to reflect a chain you did not execute.

## 5b. AUDIT THE RECORD

Before trusting a tracker, exporting, or resuming from `FINDINGS.md`, run
`investigation` with `action: "audit"`. It re-reads durable state and returns
critical issues (stale ledger, confirmed finding that no longer passes the
proof/scope/class gate, negative without a positive-control receipt, invalid
evidence) and warnings (out-of-scope observed traffic, unrecorded calls,
archived receipts). A critical issue blocks reporting until the record is
repaired or the claim is withdrawn. `export` runs the same audit and writes
`audit.json` / `audit.md` beside the ledger.

---

## 6. FALSE POSITIVE RULES

### Signals that need context, not automatic rejection:

```
- Empty data, public behavior, missing headers, version disclosure and
  introspection alone do not establish impact; check the actual invariant.
- A missing credential or a failed test may prevent verification; it does not
  prove no impact exists. Record the limitation and avoid unsupported claims.
- Origin reflection without credentials does not prove credentialed browser
  data exposure; assess the actual data, browser behavior and trust boundary.
- Documented behavior and program exclusions affect eligibility, but distinguish
  those from the technical question of whether an unintended boundary failed.
```

### Always Verify If:

```
- You can show different user's data (IDOR)
- You can execute code (RCE)
- You can access internal services (SSRF)
- You can bypass authentication (auth bypass)
- You can modify other users' data (mass assignment)
- You can escalate privileges (privilege escalation)
```

---

## 7. QUICK COMMANDS

```bash
# List current findings
/findings list

# Inspect a specific finding
/findings inspect FND-001

# Promote a candidate to verified
/promote FND-001 --evidence EVD-001 --replay REPLAY-001

# Reject a finding
/reject FND-004 --reason "intended behavior, documented in API docs"

# Generate report from findings
/report build
```

---

## 8. SUBMISSION TRANSACTIONS (the runtime ledger)

The lifecycle above ends at the report draft. The SUBMISSION itself is
a transaction owned by the runtime's submission ledger
(`submissions.json` in the hunt directory), with the state machine:

DISCOVERED → VALIDATING → VALIDATED → REPORT_DRAFTED →
AWAITING_APPROVAL → SUBMISSION_IN_PROGRESS → SUBMITTED → TRIAGED →
RESOLVED / CLOSED, with SUBMISSION_UNCERTAIN as the only detour out of
SUBMISSION_IN_PROGRESS.

Rules that override any instinct to "just submit it again":
- No transition to SUBMISSION_IN_PROGRESS without a recorded human
  approval. Approval is a ledger event with a name and a note.
- Exactly one submission per finding and per root cause — across
  sessions. The ledger persists; a resumed session sees prior
  submissions and refuses duplicates (the refusal is itself recorded).
- Uncertain outcome ⇒ reconcile, never retry. Inspect the platform's
  actual reports first: found ⇒ record the real report ID and move to
  SUBMITTED; not found ⇒ return to AWAITING_APPROVAL with the approval
  voided, so a human decides again.
- Report IDs are verified against the platform adapter's shape
  (numeric on HackerOne/Intigriti/YesWeHack, alphanumeric on
  Bugcrowd). An unverifiable ID does not confirm a submission.
- Drive it with `alphacode bug-bounty submissions --dir <hunt_dir>
  <begin|validate|draft|request-approval|approve|start|uncertain|reconcile|confirm|triage|close|list>`.

---

## 9. CLASS PROOF DISCIPLINE (the label comes from the evidence)

A finding's class is a claim about what the evidence proves, not a
label for the hypothesis that sent you there. Before a candidate is
promoted under a class, its record must contain that class's required
proof artifact:

| Class | Required proof artifact |
|-------|-------------------------|
| SQL injection (in-band) | Extracted data or schema |
| SQL injection (boolean-blind) | A baseline/treatment differential |
| SQL injection (time-based) | A **measured** delay over a stated threshold vs a **measured** baseline |
| NoSQL injection | Returned foreign records, or a differential |
| XSS (reflected) | The payload executing in a named context (victim browser, admin view) |
| XSS (stored) | The payload executing in a context served to a **different principal than its author** (victim or admin view, a second account, in-browser retrieval) — execution in the author's own response proves reflected, not stored |
| DOM XSS | The source→sink path **and** the execution context |
| IDOR / BOLA | Another actor's object, with **both actors named** |
| BFLA | The privileged action succeeding for the unprivileged actor |
| Cross-tenant access | The other tenant's object, both tenants named |
| SSRF | An internal response body, or a callback received at your listener |
| SSRF (bypass claim) | The above **plus** the blocked-control / accepted-bypass pair |
| Path traversal / LFI | Contents of a file outside the web root |
| RFI | Remote content **executed** by the server (a marker only it had) |
| File upload | The file reachable or executed at the **server-chosen** path |
| XXE | The resolved entity's content |
| Deserialization | An execution artifact (file created, callback, command output) |
| Business logic / payment | The state change in the application's own response, or on re-read |
| GraphQL authorization | Another actor's record returned by the query |
| Command injection | Command output, a callback, a created file, or a measured timing differential |
| SSTI | An evaluated result beyond the payload's literal text |
| Race condition | The double-effect state, read back from the application |
| CSRF | The state change in the application's own response, or on re-read, caused by the cross-site request — a tokenless form existing is a candidate, the change is the proof |
| Open redirect | The redirect chain **followed** to an attacker-controlled destination, with the controlled content observed at the end of it — a 3xx naming your host that is never followed is a candidate |
| Cache poisoning | The poisoned entry **served again** to a subsequent clean request — one reflected response is not poisoning |
| Rate-limit bypass | A **counted** series of requests accepted beyond the stated limit, with the count and the limit both recorded |
| OAuth misconfiguration | The flow landing where it should not: a code/token delivered to a controlled destination **and redeemed**, another account linked, or a session established as the other principal — a permissive-looking `redirect_uri` alone is a candidate |
| CORS misconfiguration | The authenticated response body **actually read cross-origin** (data in hand), not merely an `Access-Control-Allow-Origin` reflection header |
| JWT attack | The forged/altered token **accepted** by a protected endpoint as a privileged or other identity — a token that merely parses is a candidate |
| Session fixation / undead session | The fixated or killed-should-be session id **accepted after** the event that should have rotated/killed it, acting as the authenticated principal |
| Authentication bypass | An authenticated/privileged response obtained **without valid credentials** for that identity |

**Declare the artifact.** Tag the finding record with
`proof_artifact:<slug>` for each artifact it presents. The accepted
slugs are exactly: `extracted_data`, `differential`,
`measured_delay`, `execution_context`, `source_sink_path`,
`cross_actor_object`, `privileged_action_by_unprivileged`,
`internal_response_or_callback`, `bypass_pair`,
`out_of_root_contents`, `remote_content_executed`,
`uploaded_file_reachable`, `resolved_entity_content`,
`execution_artifact`, `state_change_in_response`,
`controlled_redirect_target`, `counted_requests_beyond_limit`.
An artifact you produced but did not declare downgrades the finding
exactly as if you had not produced it.

**XSS without a browser is rung-2, labelled.** When no browser
execution is available, a reflected marker in a named executable
context (script block, event-handler attribute, javascript: URL —
shown with `raw:true`, since the default display strips script
blocks) plus the encoding analysis for that context is
*candidate-plus*: file it as an observation labelled rung-2 with the
missing execution step named, never as confirmed XSS. Stored XSS
additionally needs the second principal; author-only reflection
proves neither stored nor confirmed.

**Blind SSRF.** Prefer a callback at a listener you control
(`internal_response_or_callback`): the built-in `oob` tool is that
listener — `action=start` returns a token `callback_url`, embed it
plus a probe label in the probe, `action=poll` reads the hit (peer
IP + label). Its bound: the target must route back to this host
(lab/LAN, forwarded port, or operator tunnel via `public_base_url`);
a loopback listener proves nothing against a remote target. When no
reachable listener exists, the producible artifact is a measured
differential: baseline timing/error signature for a known-dead
internal address versus the candidate, repeated enough to state
medians, or a DNS resolution oracle you can observe. Record both
numbers and the control; a single slow response is an observation,
and no callback received is inconclusive — never imply one.

Rules that follow from the table:

- **Downgrade, don't dress up.** A candidate without its class's
  artifact is emitted as an **OBSERVATION**, labelled with the class
  the evidence *does* support (or unclassified), with the missing
  artifact named. It is never promoted to a finding under the
  unproven class, and its severity is not argued from the unproven
  class's impact.
- **Confirm the endpoint under test.** Evidence gathered on endpoint B
  does not satisfy a hypothesis about endpoint A. If B turns out to be
  vulnerable, it is reported under B's own class and evidence; A's row
  in the coverage ledger stays open (or closes as tested-not-vulnerable
  only when A itself was tested).
- **Negative control, every class.** For each class claimed, probe one
  hardened sibling (a neighbouring endpoint/object of the same kind)
  and record it as tested-not-vulnerable. If the control *also*
  "hits", the proof is an artifact of the test method — flag the
  candidate as a probable false positive and re-derive the proof
  before promoting anything.
- **Label from evidence.** When the proof establishes a different
  class than the one hypothesised (the SSRF probe that turns out to be
  an open redirect; the "SQLi" that is only an error disclosure),
  file it under the class the evidence supports. The requested class
  remains unproven and stays on the coverage ledger as such.

The same table exists as data in the runtime
(`class_proof::CLASS_PROOF_TABLE`); the two must not drift — the
table here is the contract the agent works to, the table there is
the same requirements in machine-readable form for gates and
audits.

**Structured emission.** A promoted finding is always emitted with
its structured line — `FINDING: <class> | <endpoint> | <parameter> |
<payload> | <evidence>` — in the hunt output and in the report, next
to the human-readable write-up. The evidence field names the proof
artifact from the table above (the runtime renders the identical
line from the finding record: `Finding::structured_line`). An
observation is emitted as an observation, never dressed in the
FINDING line's shape.
